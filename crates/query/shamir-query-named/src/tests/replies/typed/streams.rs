//! Exports, changes, migrations and replication.

use shamir_query_types::admin::types::{
    ChangeOpKind, ChangesSinceEvent, ChangesSinceRecordChange, ChangesSinceResponse,
    SchemaMigrationApplyResult, SchemaMigrationErrorCode, SeedInstallationState,
    SeedLineageIdentity, SeedRepositoryLiveStatus, SeedStatusRow, SeedSubscriptionLiveStatus,
};
use shamir_query_types::read::TypedReplyDto;
use shamir_types::access::Actor;
use shamir_types::types::record_id::RecordId;

use super::receipts::{shared, text, written, Typed};

pub(super) fn exports() -> Vec<Typed> {
    vec![
        shared(
            "typed-reply-export-start-receipt",
            r#"{"start_export": true, "database": "app"}"#,
            r#"{"typedReply": 0, "export_id": "exp-1"}"#,
        ),
        shared(
            "typed-reply-export-status-receipt",
            r#"{"export_status": true}"#,
            r#"{
                "typedReply": 1,
                "export_id": "exp-1",
                "phase": "done",
                "sections": 2,
                "items": 300,
                "bytes": 70000,
                "artifact_name": "exp-1.dump",
                "failure": null
            }"#,
        ),
        shared(
            "typed-reply-export-status-failed-receipt",
            r#"{"export_status": true}"#,
            r#"{
                "typedReply": 1,
                "export_id": "exp-1",
                "phase": "failed",
                "sections": 0,
                "items": 0,
                "bytes": 0,
                "artifact_name": null,
                "failure": "io"
            }"#,
        ),
        shared(
            "typed-reply-export-cancel-receipt",
            r#"{"cancel_export": true}"#,
            r#"{"typedReply": 2, "cancelled": true}"#,
        ),
    ]
}

/// A record of the journal: its id and the bytes it is stored as.
fn put(value: &[u8]) -> ChangesSinceRecordChange {
    let id: RecordId = "8C2kCzsB2fJy9MiZos1mS".parse().unwrap();
    ChangesSinceRecordChange {
        table: text("users"),
        key: id.0.to_vec(),
        op: ChangeOpKind::Put,
        value: Some(value.to_vec()),
        incarnation: None,
    }
}

pub(super) fn changes() -> Vec<Typed> {
    vec![
        shared(
            "typed-reply-changes-since-events",
            r#"{"changes_since": 7}"#,
            r#"{
                "typedReply": 4,
                "changes_since": 7,
                "events": [
                    {
                        "repo": "main",
                        "commit_version": 8,
                        "tx_id": 9,
                        "actor": "System",
                        "timestamp_ns": {"$i64": "1700000000000000000"},
                        "changes": [
                            {
                                "table": "users",
                                "key": {"$bin": "AQI"},
                                "op": "Put",
                                "value": {"$bin": "Bcg"}
                            },
                            {
                                "table": "users",
                                "key": {"$bin": "Aw"},
                                "op": "Delete",
                                "value": null
                            }
                        ]
                    },
                    {
                        "repo": "main",
                        "commit_version": 10,
                        "tx_id": 11,
                        "actor": {"Admin": 42},
                        "timestamp_ns": 12,
                        "changes": []
                    },
                    {
                        "repo": "main",
                        "commit_version": 13,
                        "tx_id": 14,
                        "actor": {"User": {"$u64": "18446744073709551615"}},
                        "timestamp_ns": 15,
                        "changes": []
                    }
                ],
                "gap_at": null,
                "visible_through": 15
            }"#,
        ),
        written(
            "changes with their records",
            r#"{"changes_since": 1}"#,
            TypedReplyDto::ChangesSinceResponse(ChangesSinceResponse {
                changes_since: 1,
                events: vec![ChangesSinceEvent {
                    repo: text("main"),
                    commit_version: 2,
                    tx_id: 3,
                    actor: Actor::System,
                    timestamp_ns: 4,
                    changes: vec![
                        // {name: "ann", body: {$fn: 1}}
                        put(&[
                            0x82, 0xc4, 1, 2, 0xa3, b'a', b'n', b'n', 0xc4, 1, 8, 0x81, 0xc4, 1, 9,
                            1,
                        ]),
                        put(&[0x80]),
                        // No records: a number, a map with a byte behind it, one
                        // with a text for a key, and one that is cut off.
                        put(&[5]),
                        put(&[0x81, 0xc4, 1, 2, 1, 0]),
                        put(&[0x81, 0xa1, b'a', 1]),
                        put(&[0x82, 0xc4, 1, 2, 1]),
                    ],
                }],
                gap_at: None,
                visible_through: Some(2),
                lineage_id: Some("00112233445566778899aabbccddeeff".to_string()),
                history_epoch: Some(9),
            }),
            r#"{
                "typedReply": 4,
                "changes_since": 1,
                "events": [
                    {
                        "repo": "main",
                        "commit_version": 2,
                        "tx_id": 3,
                        "actor": "System",
                        "timestamp_ns": 4,
                        "changes": [
                            {
                                "table": "users",
                                "key": "8C2kCzsB2fJy9MiZos1mS",
                                "op": "Put",
                                "value": {"name": "ann", "body": {"$map": {"$fn": 1}}}
                            },
                            {
                                "table": "users",
                                "key": "8C2kCzsB2fJy9MiZos1mS",
                                "op": "Put",
                                "value": {}
                            },
                            {
                                "table": "users",
                                "key": "8C2kCzsB2fJy9MiZos1mS",
                                "op": "Put",
                                "value": {"$bin": "BQ"}
                            },
                            {
                                "table": "users",
                                "key": "8C2kCzsB2fJy9MiZos1mS",
                                "op": "Put",
                                "value": {"$bin": "gcQBAgEA"}
                            },
                            {
                                "table": "users",
                                "key": "8C2kCzsB2fJy9MiZos1mS",
                                "op": "Put",
                                "value": {"$bin": "gaFhAQ"}
                            },
                            {
                                "table": "users",
                                "key": "8C2kCzsB2fJy9MiZos1mS",
                                "op": "Put",
                                "value": {"$bin": "gsQBAgE"}
                            }
                        ]
                    }
                ],
                "gap_at": null,
                "visible_through": 2,
                "lineage_id": "00112233445566778899aabbccddeeff",
                "history_epoch": 9
            }"#,
        ),
        written(
            "changes with the incarnation of the table",
            r#"{"changes_since": 1, "incarnations": true}"#,
            TypedReplyDto::ChangesSinceResponse(ChangesSinceResponse {
                changes_since: 1,
                events: vec![ChangesSinceEvent {
                    repo: text("main"),
                    commit_version: 2,
                    tx_id: 3,
                    actor: Actor::System,
                    timestamp_ns: 4,
                    changes: vec![ChangesSinceRecordChange {
                        table: text("users"),
                        key: vec![3],
                        op: ChangeOpKind::Delete,
                        value: None,
                        incarnation: Some([9; 16]),
                    }],
                }],
                gap_at: Some(2),
                visible_through: None,
                lineage_id: Some("00112233445566778899aabbccddeeff".to_string()),
                history_epoch: Some(9),
            }),
            r#"{
                "typedReply": 4,
                "changes_since": 1,
                "events": [
                    {
                        "repo": "main",
                        "commit_version": 2,
                        "tx_id": 3,
                        "actor": "System",
                        "timestamp_ns": 4,
                        "changes": [
                            {
                                "table": "users",
                                "key": {"$bin": "Aw"},
                                "op": "Delete",
                                "value": null,
                                "incarnation": {"$bin": "CQkJCQkJCQkJCQkJCQkJCQ"}
                            }
                        ]
                    }
                ],
                "gap_at": 2,
                "visible_through": null,
                "lineage_id": "00112233445566778899aabbccddeeff",
                "history_epoch": 9
            }"#,
        ),
        written(
            "changes since with lineage and no history epoch",
            r#"{"changes_since": 1}"#,
            TypedReplyDto::ChangesSinceResponse(ChangesSinceResponse {
                changes_since: 1,
                events: vec![],
                gap_at: None,
                visible_through: None,
                lineage_id: Some("00112233445566778899aabbccddeeff".to_string()),
                history_epoch: None,
            }),
            r#"{
                "typedReply": 4,
                "changes_since": 1,
                "events": [],
                "gap_at": null,
                "visible_through": null,
                "lineage_id": "00112233445566778899aabbccddeeff"
            }"#,
        ),
        written(
            "changes since with history epoch and no lineage",
            r#"{"changes_since": 1}"#,
            TypedReplyDto::ChangesSinceResponse(ChangesSinceResponse {
                changes_since: 1,
                events: vec![],
                gap_at: None,
                visible_through: None,
                lineage_id: None,
                history_epoch: Some(9),
            }),
            r#"{
                "typedReply": 4,
                "changes_since": 1,
                "events": [],
                "gap_at": null,
                "visible_through": null,
                "history_epoch": 9
            }"#,
        ),
        written(
            "changes since without optional lineage identity",
            r#"{"changes_since": 1}"#,
            TypedReplyDto::ChangesSinceResponse(ChangesSinceResponse {
                changes_since: 1,
                events: vec![],
                gap_at: None,
                visible_through: None,
                lineage_id: None,
                history_epoch: None,
            }),
            r#"{
                "typedReply": 4,
                "changes_since": 1,
                "events": [],
                "gap_at": null,
                "visible_through": null
            }"#,
        ),
    ]
}

const SCHEMA_STATUS: &str = r#"{
    "application_schema": true,
    "operation": "application_schema_status",
    "payload": {
        "protocol_version": 1,
        "target": {"database_identity": "8DfbjXLth7APvt3qQPgtf"}
    }
}"#;

pub(super) fn migrations() -> Vec<Typed> {
    vec![
        shared(
            "queryrecord-typed-apply-result",
            SCHEMA_STATUS,
            r#"{
                "typedReply": 5,
                "protocol_version": 1,
                "migration_id": "m",
                "ordinal": 3,
                "checksum": {"$bin": "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"},
                "status": "applied",
                "applied_at_unix_micros": 5,
                "fence_generation": 9,
                "error": null
            }"#,
        ),
        written(
            "a migration that is not applied",
            SCHEMA_STATUS,
            TypedReplyDto::SchemaMigrationApplyResult(SchemaMigrationApplyResult {
                protocol_version: 1,
                migration_id: text("m"),
                ordinal: 1,
                checksum: [0; 32],
                status: text("refused"),
                applied_at_unix_micros: None,
                fence_generation: None,
                error: Some(SchemaMigrationErrorCode::SchemaMigrationGap),
            }),
            r#"{
                "typedReply": 5,
                "protocol_version": 1,
                "migration_id": "m",
                "ordinal": 1,
                "checksum": {"$bin": "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"},
                "status": "refused",
                "applied_at_unix_micros": null,
                "fence_generation": null,
                "error": "schema_migration_gap"
            }"#,
        ),
        shared(
            "typed-reply-migration-plan-operations",
            SCHEMA_STATUS,
            r#"{
                "typedReply": 6,
                "protocol_version": 1,
                "migration": {
                    "id": "m1",
                    "ordinal": 1,
                    "display_name": "first",
                    "canonical_version": 1
                },
                "checksum": {"$bin": "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8"},
                "predecessor": {
                    "migration_id": null,
                    "ordinal": 0,
                    "checksum": {"$bin": "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8"}
                },
                "operations": [
                    {
                        "operation_index": 0,
                        "operation_kind": "create_table",
                        "target": "items",
                        "work_bound": 10,
                        "dependent_functions": [],
                        "affected_database_registrations": []
                    },
                    {
                        "operation_index": 1,
                        "operation_kind": "set_table_schema",
                        "target": "items",
                        "work_bound": null,
                        "dependent_functions": ["f"],
                        "affected_database_registrations": ["db"]
                    }
                ],
                "total_work_bound": 10,
                "warnings": ["maintenance_fence_required"],
                "recovery_summary": ["resume_under_new_fence", "review_declared_dependencies"],
                "requires_server_wide_fence": true
            }"#,
        ),
        shared(
            "typed-reply-migration-status-in-doubt",
            SCHEMA_STATUS,
            r#"{
                "typedReply": 7,
                "protocol_version": 1,
                "target": {"database_identity": "8DfbjXLth7APvt3qQPgtf"},
                "last_applied_id": "m1",
                "last_applied_ordinal": 1,
                "last_applied_checksum": {"$bin": "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8"},
                "checksum_validation": "valid",
                "in_flight": {
                    "migration_id": "m2",
                    "ordinal": 2,
                    "operation_index": 0,
                    "fence_generation": 3,
                    "status": "in_doubt",
                    "in_doubt_reason": {"code": "schema_migration_in_doubt"}
                },
                "error": null,
                "fence_generation": 3,
                "applied": [
                    {
                        "id": "m1",
                        "ordinal": 1,
                        "checksum": {"$bin": "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8"}
                    }
                ]
            }"#,
        ),
        shared(
            "typed-reply-status-error",
            SCHEMA_STATUS,
            r#"{
                "typedReply": 7,
                "protocol_version": 1,
                "target": {"database_identity": "1111111111111111"},
                "last_applied_id": null,
                "last_applied_ordinal": 0,
                "last_applied_checksum": null,
                "checksum_validation": "not_checked",
                "in_flight": null,
                "error": "schema_migration_gap",
                "fence_generation": 0,
                "applied": []
            }"#,
        ),
    ]
}

pub(super) fn replication() -> Vec<Typed> {
    let entry = r#"{"replication_status": true}"#;
    let identity = |byte: u8| {
        Some(SeedLineageIdentity {
            lineage_id: [byte; 16],
            history_epoch: 2,
        })
    };
    vec![
        shared(
            "typed-reply-seed-status-empty-envelope",
            entry,
            r#"{"typedReply": 8, "subscriptions": []}"#,
        ),
        shared(
            "typed-reply-seed-status-catalogue-fallback",
            entry,
            r#"{
                "typedReply": 8,
                "subscriptions": [
                    {
                        "rowKind": "catalogue",
                        "name": "s",
                        "upstream": "peer",
                        "publication": "p",
                        "profile": "f",
                        "binding_version": 1,
                        "binding_generation": 1,
                        "binding_destinations": [{"db": "d", "repo": "r"}],
                        "state": "paused"
                    }
                ]
            }"#,
        ),
        written(
            "a follower with every fact",
            entry,
            TypedReplyDto::SeedRepositoryStatusLive(SeedSubscriptionLiveStatus {
                subscriptions: vec![SeedStatusRow::Repository(Box::new(
                    SeedRepositoryLiveStatus {
                        db: text("app"),
                        repo: text("main"),
                        name: text("s"),
                        state: text("active"),
                        subscription_state: text("active"),
                        status_message: Some(text("fine")),
                        last_terminal_reason: Some(text("none")),
                        recorded_identity: identity(7),
                        observed_identity: identity(9),
                        upstream_bookmark: Some(1),
                        next_pull_version: Some(2),
                        local_consistent_version: Some(3),
                        certified_gap_first: Some(4),
                        certified_gap_through: Some(5),
                        artifact_digest: Some(text("d")),
                        source_db: Some(text("sdb")),
                        source_repo: Some(text("srepo")),
                        source_lineage_id: Some([7; 16]),
                        source_history_epoch: Some(6),
                        seed_source_version: Some(7),
                        local_baseline_version: Some(8),
                        schema_digest: Some(text("sd")),
                        installation_state: SeedInstallationState::Installing,
                    },
                ))],
            }),
            r#"{
                "typedReply": 8,
                "subscriptions": [
                    {
                        "rowKind": "repository",
                        "db": "app",
                        "repo": "main",
                        "name": "s",
                        "state": "active",
                        "subscription_state": "active",
                        "status_message": "fine",
                        "last_terminal_reason": "none",
                        "recorded_identity": {
                            "lineage_id": {"$bin": "BwcHBwcHBwcHBwcHBwcHBw"},
                            "history_epoch": 2
                        },
                        "observed_identity": {
                            "lineage_id": {"$bin": "CQkJCQkJCQkJCQkJCQkJCQ"},
                            "history_epoch": 2
                        },
                        "upstream_bookmark": 1,
                        "next_pull_version": 2,
                        "local_consistent_version": 3,
                        "certified_gap_first": 4,
                        "certified_gap_through": 5,
                        "artifact_digest": "d",
                        "source_db": "sdb",
                        "source_repo": "srepo",
                        "source_lineage_id": {"$bin": "BwcHBwcHBwcHBwcHBwcHBw"},
                        "source_history_epoch": 6,
                        "seed_source_version": 7,
                        "local_baseline_version": 8,
                        "schema_digest": "sd",
                        "installation_state": "installing"
                    }
                ]
            }"#,
        ),
        shared(
            "typed-reply-seed-status-repository-ordinary",
            entry,
            r#"{
                "typedReply": 8,
                "subscriptions": [
                    {
                        "rowKind": "repository",
                        "db": "d",
                        "repo": "r",
                        "name": "s",
                        "state": "paused",
                        "subscription_state": "paused",
                        "status_message": null,
                        "last_terminal_reason": null,
                        "recorded_identity": null,
                        "observed_identity": null,
                        "upstream_bookmark": 0,
                        "next_pull_version": 1,
                        "local_consistent_version": 0,
                        "certified_gap_first": null,
                        "certified_gap_through": null,
                        "artifact_digest": null,
                        "source_db": null,
                        "source_repo": null,
                        "source_lineage_id": null,
                        "source_history_epoch": null,
                        "seed_source_version": null,
                        "local_baseline_version": null,
                        "schema_digest": null,
                        "installation_state": "ordinary"
                    }
                ]
            }"#,
        ),
    ]
}
