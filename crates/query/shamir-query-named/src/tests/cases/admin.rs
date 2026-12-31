//! Users, rights, lists, replication, backups, activity and migrations.

use shamir_query_builder::ddl;
use shamir_query_builder::{
    application_schema_plan, application_schema_status, apply_application_schema_migration,
    cancel_cursor_admin, cancel_request, cancel_tx, list_activity, list_shape_stats, read_audit,
    read_log, reset_shape_stats, server_metrics, SchemaMigration,
};
use shamir_query_types::admin::observe::{
    LogLevel, LogSource, ReadAuditReq, ReadLogReq, ServerMetricsReq,
};
use shamir_query_types::admin::types::{
    SchemaMigrationApplyRequest, SchemaMigrationFunctionDependencies, SchemaMigrationPlanRequest,
    SchemaMigrationPredecessor, SchemaMigrationStatusRequest, SchemaMigrationSubmission,
    SchemaMigrationTarget,
};
use shamir_query_types::admin::{
    ActivityKind, ActivityScope, GroupRef, ListActivityReq, ListShapeStatsReq, ReplDirection,
    ReplMode, RequestExecId, ResetShapeStatsReq,
};
use shamir_query_types::batch::BatchOp;
use shamir_query_types::wire::CursorId;
use shamir_types::types::record_id::RecordId;

use super::case::{Case, Dictionary, MAIN_NAMES, SECOND_NAMES};

const NONE: &[Dictionary] = &[];
const MAIN: &[Dictionary] = &[MAIN_NAMES];

pub(in crate::tests) fn admin() -> Vec<Case> {
    [users(), rights(), lists(), replication(), node()]
        .into_iter()
        .flatten()
        .collect()
}

fn users() -> Vec<Case> {
    vec![
        Case::operation(
            "create_user",
            r#"{
                "create_user": "alice",
                "password": "secret",
                "roles": ["reader"],
                "database": "app",
                "hmac": "aa"
            }"#,
            NONE,
            ddl::create_user("alice", "secret")
                .roles(["reader"])
                .database("app")
                .hmac("aa")
                .build()
                .unwrap(),
        ),
        Case::operation(
            "drop_user",
            r#"{
                "drop_user": "alice",
                "hmac": "aa",
                "if_exists": true
            }"#,
            NONE,
            ddl::drop_user("alice")
                .hmac("aa")
                .if_exists()
                .build()
                .unwrap(),
        ),
        Case::operation(
            "grant_role",
            r#"{
                "grant_role": "reader",
                "user": "alice",
                "hmac": "aa"
            }"#,
            NONE,
            ddl::grant_role("reader", "alice")
                .hmac("aa")
                .build()
                .unwrap(),
        ),
        Case::operation(
            "revoke_role",
            r#"{
                "revoke_role": "reader",
                "user": "alice",
                "hmac": "aa"
            }"#,
            NONE,
            ddl::revoke_role("reader", "alice")
                .hmac("aa")
                .build()
                .unwrap(),
        ),
        Case::operation(
            "create_group",
            r#"{
                "create_group": "staff",
                "hmac": "aa"
            }"#,
            NONE,
            ddl::create_group("staff").hmac("aa").build().unwrap(),
        ),
        Case::operation(
            "drop_group",
            r#"{
                "drop_group": {"name": "staff"},
                "if_exists": true,
                "hmac": "aa"
            }"#,
            NONE,
            ddl::drop_group(by_name("staff"))
                .if_exists()
                .hmac("aa")
                .build()
                .unwrap(),
        ),
        Case::operation(
            "rename_group",
            r#"{
                "rename_group": {"id": 7},
                "to": "crew",
                "hmac": "aa"
            }"#,
            NONE,
            ddl::rename_group(GroupRef::Id { id: 7 }, "crew")
                .hmac("aa")
                .build()
                .unwrap(),
        ),
        Case::operation(
            "add_group_member",
            r#"{
                "add_group_member": {"name": "staff"},
                "user": {"$u64": "18446744073709551615"},
                "hmac": "aa"
            }"#,
            NONE,
            ddl::add_group_member(by_name("staff"), u64::MAX)
                .hmac("aa")
                .build()
                .unwrap(),
        ),
        Case::operation(
            "remove_group_member",
            r#"{
                "remove_group_member": {"name": "staff"},
                "user": 42,
                "hmac": "aa"
            }"#,
            NONE,
            ddl::remove_group_member(by_name("staff"), 42)
                .hmac("aa")
                .build()
                .unwrap(),
        ),
    ]
}

fn by_name(name: &str) -> GroupRef {
    GroupRef::Name {
        name: name.to_owned(),
    }
}

fn rights() -> Vec<Case> {
    vec![
        Case::operation(
            "chmod",
            r#"{
                "chmod": {"table": ["app", "main", "users"]},
                "mode": 420,
                "hmac": "aa"
            }"#,
            NONE,
            ddl::chmod(ddl::res::table("app", "main", "users"), 420)
                .hmac("aa")
                .build()
                .unwrap(),
        ),
        Case::operation(
            "chmod of a repository",
            r#"{
                "chmod": {"store": ["app", "main"]},
                "mode": 448,
                "hmac": "aa"
            }"#,
            NONE,
            ddl::chmod(ddl::res::store("app", "main"), 448)
                .hmac("aa")
                .build()
                .unwrap(),
        ),
        Case::operation(
            "chown of the compiler",
            r#"{
                "chown": {"compiler": true},
                "owner": 1,
                "hmac": "aa"
            }"#,
            NONE,
            ddl::chown(ddl::res::compiler(), 1)
                .hmac("aa")
                .build()
                .unwrap(),
        ),
        Case::operation(
            "chown",
            r#"{
                "chown": {"function_folder": ["reports", "daily"]},
                "owner": 7,
                "hmac": "aa"
            }"#,
            NONE,
            ddl::chown(ddl::res::function_folder(["reports", "daily"]), 7)
                .hmac("aa")
                .build()
                .unwrap(),
        ),
        Case::operation(
            "chgrp",
            r#"{
                "chgrp": {"function_namespace": true},
                "group": null,
                "hmac": "aa"
            }"#,
            NONE,
            ddl::chgrp(ddl::res::function_namespace(), None)
                .hmac("aa")
                .build()
                .unwrap(),
        ),
        Case::operation(
            "access_tree",
            r#"{
                "access_tree": true,
                "depth": 2,
                "db": "app"
            }"#,
            NONE,
            ddl::access_tree().depth(2).db("app").build(),
        ),
    ]
}

fn lists() -> Vec<Case> {
    vec![
        Case::operation(
            "list databases",
            r#"{
                "list": "databases"
            }"#,
            NONE,
            ddl::list_databases(),
        ),
        Case::operation(
            "list tables",
            r#"{
                "list": "tables",
                "repo": "second"
            }"#,
            &[SECOND_NAMES],
            ddl::list_tables().repo("second").build(),
        ),
        Case::operation(
            "list indexes",
            r#"{
                "list": "indexes",
                "table": "users",
                "repo": "main"
            }"#,
            MAIN,
            ddl::list_indexes("users").build(),
        ),
        Case::operation(
            "list functions",
            r#"{
                "list": "functions",
                "folder": "reports"
            }"#,
            NONE,
            ddl::list_functions().folder("reports").build(),
        ),
        Case::operation(
            "list function_folders",
            r#"{
                "list": "function_folders"
            }"#,
            NONE,
            ddl::list_function_folders().build(),
        ),
        Case::operation(
            "list function_folders of a folder",
            r#"{
                "list": "function_folders",
                "parent": "reports"
            }"#,
            NONE,
            ddl::list_function_folders().parent("reports").build(),
        ),
    ]
}

fn replication() -> Vec<Case> {
    vec![
        Case::operation(
            "create_replication_profile",
            r#"{
                "create_replication_profile": "mirror",
                "streams": [
                    {
                        "scope": {
                            "db": "app",
                            "repo": "main"
                        },
                        "direction": "both",
                        "mode": "read_write"
                    }
                ]
            }"#,
            NONE,
            ddl::replication_profile("mirror")
                .stream(
                    ddl::repl_scope("app").repo("main").build(),
                    ReplDirection::Both,
                    ReplMode::ReadWrite,
                )
                .build(),
        ),
        Case::operation(
            "create_replication_profile with defaults",
            r#"{
                "create_replication_profile": "mirror",
                "streams": [
                    {
                        "scope": {"db": "app"}
                    }
                ]
            }"#,
            NONE,
            ddl::replication_profile("mirror")
                .stream(
                    ddl::repl_scope("app").build(),
                    ReplDirection::default(),
                    ReplMode::default(),
                )
                .build(),
        ),
        Case::operation(
            "drop_replication_profile",
            r#"{
                "drop_replication_profile": "mirror",
                "hmac": "aa"
            }"#,
            NONE,
            ddl::drop_replication_profile("mirror")
                .hmac("aa")
                .build()
                .unwrap(),
        ),
        Case::operation(
            "create_publication",
            r#"{
                "create_publication": "news",
                "scopes": [
                    {
                        "db": "app",
                        "repo": "main",
                        "table": "posts"
                    }
                ]
            }"#,
            NONE,
            ddl::publication("news")
                .scope(ddl::repl_scope("app").repo("main").table("posts").build())
                .build(),
        ),
        Case::operation(
            "drop_publication",
            r#"{
                "drop_publication": "news",
                "hmac": "aa"
            }"#,
            NONE,
            ddl::drop_publication("news").hmac("aa").build().unwrap(),
        ),
        Case::operation(
            "create_subscription",
            r#"{
                "create_subscription": "feed",
                "upstream": "leader",
                "publication": "news",
                "profile": "mirror",
                "paused": true
            }"#,
            NONE,
            ddl::paused_subscription("feed", "leader", "news", "mirror"),
        ),
        Case::operation(
            "drop_subscription",
            r#"{
                "drop_subscription": "feed",
                "hmac": "aa",
                "confirm_quarantine": true
            }"#,
            NONE,
            ddl::drop_subscription("feed")
                .hmac("aa")
                .confirm_quarantine()
                .build()
                .unwrap(),
        ),
        Case::operation(
            "alter_subscription",
            r#"{
                "alter_subscription": "feed",
                "action": {"set_profile": "mirror2"}
            }"#,
            NONE,
            ddl::alter_subscription("feed")
                .set_profile("mirror2")
                .build()
                .unwrap(),
        ),
        Case::operation(
            "alter_subscription with a unit action",
            r#"{
                "alter_subscription": "feed",
                "action": "resume"
            }"#,
            NONE,
            ddl::alter_subscription("feed").resume().build().unwrap(),
        ),
        Case::operation(
            "list_publications",
            r#"{
                "list_publications": true
            }"#,
            NONE,
            ddl::list_publications(),
        ),
        Case::operation(
            "list_subscriptions",
            r#"{
                "list_subscriptions": true
            }"#,
            NONE,
            ddl::list_subscriptions(),
        ),
        Case::operation(
            "replication_status",
            r#"{
                "replication_status": true
            }"#,
            NONE,
            ddl::replication_status(),
        ),
        Case::operation(
            "list_journal_holds",
            r#"{
                "list_journal_holds": "main"
            }"#,
            NONE,
            ddl::list_journal_holds("main"),
        ),
        Case::operation(
            "cancel_journal_hold",
            r#"{
                "cancel_journal_hold": "h1",
                "repo": "main"
            }"#,
            MAIN,
            ddl::cancel_journal_hold("main", "h1"),
        ),
    ]
}

fn node() -> Vec<Case> {
    let activity = ListActivityReq {
        scope: ActivityScope::Own,
        kind: ActivityKind::Requests,
        limit: Some(10),
        continuation: Some("page-2".to_owned()),
    };
    let shapes = ListShapeStatsReq {
        repo: "main".to_owned(),
        limit: None,
    };
    let reset = ResetShapeStatsReq {
        repo: "main".to_owned(),
    };
    let text = |text: &str| Some(text.to_owned());
    // Its texts are no field names: no repository is declared for them.
    let log = ReadLogReq {
        source: Some(LogSource::File),
        min_level: Some(LogLevel::Warn),
        target_prefix: text("shamir_server"),
        substring: text("name"),
        from_time_ns: Some(1_700_000_000_000_000_000),
        through_time_ns: Some(u64::MAX),
        limit: Some(50),
        continuation: text("AQID"),
    };
    let audit = ReadAuditReq {
        from_time_ns: Some(5),
        through_time_ns: Some(1_700_000_000_000_000_000),
        user: text("alice"),
        event: text("alter_repo"),
        result: text("ok"),
        limit: Some(20),
        continuation: text("AQID"),
    };
    let metrics = ServerMetricsReq {
        name_prefix: text("shamir_wal"),
        limit: Some(5),
    };
    vec![
        Case::operation(
            "start_backup",
            r#"{
                "start_backup": true,
                "to": "nightly"
            }"#,
            NONE,
            ddl::start_backup("nightly"),
        ),
        Case::operation(
            "backup_status",
            r#"{
                "backup_status": true
            }"#,
            NONE,
            ddl::backup_status(),
        ),
        Case::operation(
            "cancel_backup",
            r#"{
                "cancel_backup": true
            }"#,
            NONE,
            ddl::cancel_backup(),
        ),
        Case::operation(
            "start_export",
            r#"{
                "start_export": true,
                "database": "app",
                "repo": "main",
                "table": "users",
                "schema_only": true,
                "include_artifacts": true
            }"#,
            MAIN,
            ddl::start_export("app")
                .repo("main")
                .table("users")
                .schema_only(true)
                .include_artifacts(true)
                .build(),
        ),
        Case::operation(
            "export_status",
            r#"{
                "export_status": true
            }"#,
            NONE,
            ddl::export_status(),
        ),
        Case::operation(
            "cancel_export",
            r#"{
                "cancel_export": true
            }"#,
            NONE,
            ddl::cancel_export(),
        ),
        Case::operation(
            "list_activity",
            r#"{
                "list_activity": true,
                "scope": "own",
                "kind": "requests",
                "limit": 10,
                "continuation": "page-2"
            }"#,
            NONE,
            list_activity(activity),
        ),
        Case::operation(
            "cancel_request",
            r#"{
                "cancel_request": 7
            }"#,
            NONE,
            cancel_request(RequestExecId(7)),
        ),
        Case::operation(
            "cancel_tx",
            r#"{
                "cancel_tx": {"$u64": "18446744073709551615"}
            }"#,
            NONE,
            cancel_tx(u64::MAX),
        ),
        Case::operation(
            "cancel_cursor_admin",
            r#"{
                "cancel_cursor_admin": 9
            }"#,
            NONE,
            cancel_cursor_admin(CursorId(9)),
        ),
        Case::operation(
            "list_shape_stats",
            r#"{
                "list_shape_stats": true,
                "repo": "main"
            }"#,
            MAIN,
            list_shape_stats(shapes),
        ),
        Case::operation(
            "reset_shape_stats",
            r#"{
                "reset_shape_stats": true,
                "repo": "main"
            }"#,
            MAIN,
            reset_shape_stats(reset),
        ),
        Case::operation(
            "read_log",
            r#"{
                "read_log": true,
                "source": "file",
                "min_level": "warn",
                "target_prefix": "shamir_server",
                "substring": "name",
                "from_time_ns": {"$i64": "1700000000000000000"},
                "through_time_ns": {"$u64": "18446744073709551615"},
                "limit": 50,
                "continuation": "AQID"
            }"#,
            NONE,
            read_log(log),
        ),
        Case::operation(
            "read_log of the newest lines",
            r#"{
                "read_log": true
            }"#,
            NONE,
            read_log(ReadLogReq::default()),
        ),
        Case::operation(
            "read_audit",
            r#"{
                "read_audit": true,
                "from_time_ns": 5,
                "through_time_ns": {"$u64": "1700000000000000000"},
                "user": "alice",
                "event": "alter_repo",
                "result": "ok",
                "limit": 20,
                "continuation": "AQID"
            }"#,
            NONE,
            read_audit(audit),
        ),
        Case::operation(
            "server_metrics",
            r#"{
                "server_metrics": true,
                "name_prefix": "shamir_wal",
                "limit": 5
            }"#,
            NONE,
            server_metrics(metrics),
        ),
    ]
}

/// The application-schema operations. Their field names belong to the
/// repository of each step, which the request then declares.
pub(in crate::tests) fn migrations() -> Vec<Case> {
    let target = SchemaMigrationTarget {
        database_identity: "8DfbjXLth7APvt3qQPgtf".parse::<RecordId>().unwrap(),
    };
    let predecessor = |migration_id: Option<&str>| SchemaMigrationPredecessor {
        migration_id: migration_id.map(str::to_owned),
        ordinal: 0,
        checksum: [0; 32],
    };
    let step = |step: BatchOp| {
        let body = SchemaMigration::new("m1", 1, "first")
            .dependencies(vec![SchemaMigrationFunctionDependencies {
                function: "text/slug".to_owned(),
                depends_on: vec!["text/trim".to_owned()],
            }])
            .op(step)
            .unwrap()
            .build()
            .unwrap();
        SchemaMigrationSubmission::new(&body, [5; 32])
    };
    let index = ddl::create_index("by_city", "users")
        .fields([vec!["address".to_owned(), "city".to_owned()]])
        .repo("second")
        .build(&SECOND_NAMES)
        .unwrap();
    let checksum = |byte: u8| format!("[{}]", vec![byte.to_string(); 32].join(", "));
    let plan = format!(
        r#"{{
            "application_schema": true,
            "operation": "application_schema_plan",
            "payload": {{
                "protocol_version": 1,
                "target": {{"database_identity": "8DfbjXLth7APvt3qQPgtf"}},
                "expected_predecessor": {{
                    "migration_id": "m0",
                    "ordinal": 0,
                    "checksum": {}
                }},
                "migrations": [
                    {{
                        "metadata": {{
                            "id": "m1",
                            "ordinal": 1,
                            "display_name": "first",
                            "canonical_version": 1
                        }},
                        "function_dependencies": [
                            {{
                                "function": "text/slug",
                                "depends_on": ["text/trim"]
                            }}
                        ],
                        "operations": [
                            {{
                                "operation": "create_index",
                                "payload": {{
                                    "create_index": "by_city",
                                    "table": "users",
                                    "fields": [["address", "city"]],
                                    "repo": "second"
                                }}
                            }}
                        ],
                        "checksum": {}
                    }}
                ]
            }}
        }}"#,
        checksum(0),
        checksum(5),
    );
    vec![
        Case::operation(
            "application_schema_status",
            r#"{
                "application_schema": true,
                "operation": "application_schema_status",
                "payload": {
                    "protocol_version": 1,
                    "target": {"database_identity": "8DfbjXLth7APvt3qQPgtf"}
                }
            }"#,
            NONE,
            application_schema_status(SchemaMigrationStatusRequest {
                protocol_version: 1,
                target,
            }),
        ),
        Case::operation(
            "application_schema_plan",
            &plan,
            &[SECOND_NAMES],
            application_schema_plan(SchemaMigrationPlanRequest {
                protocol_version: 1,
                target,
                expected_predecessor: predecessor(Some("m0")),
                migrations: vec![step(index)],
            }),
        ),
        Case::operation(
            "apply_application_schema_migration",
            r#"{
                "application_schema": true,
                "operation": "apply_application_schema_migration",
                "payload": {
                    "protocol_version": 1,
                    "target": {"database_identity": "8DfbjXLth7APvt3qQPgtf"},
                    "expected_predecessor": {
                        "ordinal": 0,
                        "checksum": {"$bin": "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"}
                    },
                    "expected_fence_generation": 4,
                    "migration": {
                        "metadata": {
                            "id": "m1",
                            "ordinal": 1,
                            "display_name": "first",
                            "canonical_version": 1
                        },
                        "function_dependencies": [
                            {
                                "function": "text/slug",
                                "depends_on": ["text/trim"]
                            }
                        ],
                        "operations": [
                            {
                                "operation": "remove_schema_rule",
                                "payload": {
                                    "remove_schema_rule": "users",
                                    "path": ["email"]
                                }
                            }
                        ],
                        "checksum": {"$bin": "BQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQU"}
                    }
                }
            }"#,
            MAIN,
            apply_application_schema_migration(SchemaMigrationApplyRequest {
                protocol_version: 1,
                target,
                expected_predecessor: predecessor(None),
                expected_fence_generation: 4,
                migration: step(
                    ddl::remove_schema_rule("users", ["email"])
                        .build(&MAIN_NAMES)
                        .unwrap(),
                ),
            }),
        ),
    ]
}
