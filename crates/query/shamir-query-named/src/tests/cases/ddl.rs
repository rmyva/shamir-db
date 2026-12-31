//! Databases, repositories, tables, indexes, schemas, functions, validators,
//! dictionaries and history.

use shamir_query_builder::{ddl, val};
use shamir_query_types::admin::{BufferConfigDto, BufferConfigPatch, PurgeScope, Retention};
use shamir_query_types::write::DVal;
use shamir_query_types::{
    DurabilityOverride, ReplicationServe, RetentionOverflow, WalCommitTier, WriteOp,
};
use shamir_types::types::record_id::RecordId;

use super::case::{Case, Dictionary, MAIN_NAMES, SECOND_NAMES};

/// The scope table of an operation that names no repository.
const NONE: &[Dictionary] = &[];
const MAIN: &[Dictionary] = &[MAIN_NAMES];

pub(in crate::tests) fn ddl() -> Vec<Case> {
    [catalogue(), indexes(), schemas(), code(), history()]
        .into_iter()
        .flatten()
        .collect()
}

fn catalogue() -> Vec<Case> {
    let durability = DurabilityOverride {
        wal_commit: Some(WalCommitTier::Synced),
        wal_retention_max_bytes: std::num::NonZeroU64::new(4096),
        ..DurabilityOverride::default()
    };
    let every_durability = DurabilityOverride {
        wal_commit: Some(WalCommitTier::Buffered),
        wal_retention_max_bytes: std::num::NonZeroU64::new(1),
        on_wal_retention_exceeded: Some(RetentionOverflow::DeclareGap),
        replication_serve: Some(ReplicationServe::CompletedReseed),
        changelog_retention_max_age_secs: std::num::NonZeroU64::new(60),
        changelog_retention_max_bytes: std::num::NonZeroU64::new(u64::MAX),
    };
    let config = BufferConfigDto {
        max_bytes: 4096,
        max_entries: 32,
        ttl_ms: None,
    };
    // An explicit null clears the limit; a left-out one stays.
    let patch = BufferConfigPatch {
        max_bytes: None,
        max_entries: Some(64),
        ttl_ms: Some(None),
    };
    vec![
        Case::operation(
            "create_db",
            r#"{
                "create_db": "archive",
                "if_not_exists": true
            }"#,
            NONE,
            ddl::create_db("archive").if_not_exists().build(),
        ),
        Case::operation(
            "drop_db",
            r#"{
                "drop_db": "archive",
                "hmac": "confirm",
                "cascade": true,
                "if_exists": false
            }"#,
            NONE,
            ddl::drop_db("archive")
                .hmac("confirm")
                .cascade()
                .build()
                .unwrap(),
        ),
        Case::operation(
            "rename_db",
            r#"{
                "rename_db": "archive",
                "to": "old"
            }"#,
            NONE,
            ddl::rename_db("archive", "old").build(),
        ),
        Case::operation(
            "create_repo",
            r#"{
                "create_repo": "staging",
                "engine": "mem",
                "tables": ["users", "orders"],
                "durability": {
                    "wal_commit": "synced",
                    "wal_retention_max_bytes": 4096
                }
            }"#,
            NONE,
            ddl::create_repo("staging")
                .engine("mem")
                .tables(["users", "orders"])
                .durability(durability)
                .build(),
        ),
        Case::operation(
            "drop_repo",
            r#"{
                "drop_repo": "staging",
                "hmac": "aa",
                "if_exists": true
            }"#,
            NONE,
            ddl::drop_repo("staging")
                .hmac("aa")
                .if_exists()
                .build()
                .unwrap(),
        ),
        Case::operation(
            "rename_repo",
            r#"{
                "rename_repo": "staging",
                "to": "preview"
            }"#,
            NONE,
            ddl::rename_repo("staging", "preview").build(),
        ),
        Case::operation(
            "alter_repo",
            r#"{
                "alter_repo": "main",
                "durability": {
                    "wal_commit": "synced",
                    "wal_retention_max_bytes": {"$u64": "4096"}
                }
            }"#,
            NONE,
            ddl::alter_repo("main").durability(Some(durability)).build(),
        ),
        Case::operation(
            "alter_repo with every durability setting",
            r#"{
                "alter_repo": "main",
                "durability": {
                    "wal_commit": "buffered",
                    "wal_retention_max_bytes": 1,
                    "on_wal_retention_exceeded": "declare_gap",
                    "replication_serve": "completed_reseed",
                    "changelog_retention_max_age_secs": 60,
                    "changelog_retention_max_bytes": {"$u64": "18446744073709551615"}
                }
            }"#,
            NONE,
            ddl::alter_repo("main")
                .durability(Some(every_durability))
                .build(),
        ),
        Case::operation(
            "describe_repo",
            r#"{
                "describe_repo": "main"
            }"#,
            NONE,
            ddl::describe_repo("main").build(),
        ),
        Case::operation(
            "create_table",
            r#"{
                "create_table": "users",
                "repo": "main",
                "if_not_exists": true
            }"#,
            MAIN,
            ddl::create_table("users").if_not_exists().build(),
        ),
        Case::operation(
            "drop_table",
            r#"{
                "drop_table": "users",
                "repo": "second",
                "hmac": "aa",
                "cascade": true
            }"#,
            &[SECOND_NAMES],
            ddl::drop_table("users")
                .repo("second")
                .hmac("aa")
                .cascade()
                .build()
                .unwrap(),
        ),
        Case::operation(
            "rename_table",
            r#"{
                "rename_table": "users",
                "to": "people",
                "repo": "main"
            }"#,
            MAIN,
            ddl::rename_table("users", "people").build(),
        ),
        Case::operation(
            "describe_table",
            r#"{
                "describe_table": "users",
                "repo": "main"
            }"#,
            MAIN,
            ddl::describe_table("users").build(),
        ),
        // The reply carries field ids: `main` is declared although only the
        // default names it.
        Case::operation(
            "describe_table without its repository",
            r#"{
                "describe_table": "users"
            }"#,
            MAIN,
            ddl::describe_table("users").build(),
        ),
        Case::operation(
            "set_buffer_config",
            r#"{
                "set_buffer_config": "users",
                "repo": "main",
                "config": {
                    "max_bytes": 4096,
                    "max_entries": 32
                }
            }"#,
            MAIN,
            ddl::set_buffer_config("users", config).build(),
        ),
        Case::operation(
            "get_buffer_config",
            r#"{
                "get_buffer_config": "users"
            }"#,
            NONE,
            ddl::get_buffer_config("users").build(),
        ),
        Case::operation(
            "alter_buffer_config",
            r#"{
                "alter_buffer_config": "users",
                "repo": "main",
                "patch": {
                    "max_entries": 64,
                    "ttl_ms": null
                }
            }"#,
            MAIN,
            ddl::alter_buffer_config("users", patch).build(),
        ),
    ]
}

fn indexes() -> Vec<Case> {
    let request_id: RecordId = "8DfbjXLth7APvt3qQPgtf".parse().unwrap();
    vec![
        Case::operation(
            "create_index",
            r#"{
                "create_index": "by_city",
                "table": "users",
                "fields": [["address", "city"], ["email"]],
                "unique": true,
                "sorted": false,
                "repo": "main"
            }"#,
            MAIN,
            ddl::create_index("by_city", "users")
                .fields([
                    vec!["address".to_owned(), "city".to_owned()],
                    vec!["email".to_owned()],
                ])
                .unique()
                .build(&MAIN_NAMES)
                .unwrap(),
        ),
        Case::operation(
            "create_index with every option",
            r#"{
                "create_index": "by_total",
                "table": "orders",
                "fields": [["total"]],
                "repo": "second",
                "index_type": "functional",
                "functional_op": "mod",
                "functional_args": [7, {"$f64": "2"}],
                "if_not_exists": true
            }"#,
            &[SECOND_NAMES],
            ddl::create_index("by_total", "orders")
                .field("total")
                .repo("second")
                .index_type("functional")
                .functional_op("mod")
                .functional_args(vec![DVal::Int(7), DVal::Float(2.0)])
                .if_not_exists()
                .build(&SECOND_NAMES)
                .unwrap(),
        ),
        Case::operation(
            "create_index for vectors",
            r#"{
                "create_index": "by_body",
                "table": "notes",
                "fields": [["body"]],
                "index_type": "vector",
                "vector_dim": 3,
                "vector_metric": "cosine",
                "vector_quantization": "sq8"
            }"#,
            MAIN,
            ddl::create_index("by_body", "notes")
                .field("body")
                .index_type("vector")
                .vector_dim(3)
                .vector_metric("cosine")
                .vector_quantization("sq8")
                .build(&MAIN_NAMES)
                .unwrap(),
        ),
        Case::operation(
            "create_index for texts",
            r#"{
                "create_index": "by_words",
                "table": "notes",
                "fields": [["body"]],
                "index_type": "fts",
                "fts_tokenizer": "unicode",
                "fts_language": "english"
            }"#,
            MAIN,
            ddl::create_index("by_words", "notes")
                .field("body")
                .index_type("fts")
                .fts_tokenizer("unicode")
                .fts_language("english")
                .build(&MAIN_NAMES)
                .unwrap(),
        ),
        Case::operation(
            "create_index with included fields",
            r#"{
                "create_index": "by_age",
                "table": "users",
                "fields": [["age"]],
                "sorted": true,
                "include": [["email"], ["address", "city"]]
            }"#,
            MAIN,
            ddl::create_index("by_age", "users")
                .field("age")
                .sorted()
                .include([
                    vec!["email".to_owned()],
                    vec!["address".to_owned(), "city".to_owned()],
                ])
                .build(&MAIN_NAMES)
                .unwrap(),
        ),
        Case::operation(
            "drop_index",
            r#"{
                "drop_index": "by_city",
                "table": "users",
                "repo": "main",
                "hmac": "aa",
                "if_exists": true
            }"#,
            MAIN,
            ddl::drop_index("by_city", "users")
                .hmac("aa")
                .if_exists()
                .build()
                .unwrap(),
        ),
        Case::operation(
            "rename_index",
            r#"{
                "rename_index": "by_city",
                "to": "city",
                "table": "users",
                "repo": "main",
                "request_id": "8DfbjXLth7APvt3qQPgtf"
            }"#,
            MAIN,
            ddl::rename_index("users", "by_city", "city")
                .request_id(request_id)
                .build(),
        ),
    ]
}

fn schemas() -> Vec<Case> {
    let email = || ddl::field(["email"]).string().required().max_len(255);
    let every_constraint = ddl::field(["address", "zip"])
        .int()
        .nullable()
        .unsigned()
        .min(0)
        .max_f64(99999.5)
        .one_of([DVal::Int(1), DVal::String("x".to_owned())])
        .default(7)
        .format("email")
        .compare(["total"], ">=")
        .foreign_key_with_actions(
            "cities",
            "id",
            shamir_query_types::admin::FkAction::Cascade,
            shamir_query_types::admin::FkAction::SetNull,
        )
        .unique()
        .auto_now_add();
    let mut other_constraints = ddl::field(["tags"])
        .type_tag("list")
        .len(3)
        .min_len(1)
        .array_of("string")
        .scalar("text/is_slug")
        .auto_now()
        .build(&MAIN_NAMES)
        .unwrap();
    other_constraints.keyset_safe = true;
    let email_or_null = ddl::field(["email"]).string().nullable();
    let email_or_null = email_or_null.default(val::null());
    vec![
        Case::operation(
            "create_table with a schema",
            r#"{
                "create_table": "users",
                "repo": "main",
                "retention": {"max_count": 10},
                "schema": [
                    {
                        "path": ["email"],
                        "type": "string",
                        "required": true,
                        "max_len": 255
                    }
                ]
            }"#,
            MAIN,
            ddl::create_table("users")
                .retention(Retention {
                    max_age_secs: None,
                    max_count: Some(10),
                    min_count: None,
                })
                .schema([email().build(&MAIN_NAMES).unwrap()])
                .build(),
        ),
        Case::operation(
            "set_table_schema",
            r#"{
                "set_table_schema": "users",
                "repo": "main",
                "schema": [
                    {
                        "path": ["email"],
                        "type": "string",
                        "required": true,
                        "max_len": 255
                    }
                ],
                "expected_version": 3
            }"#,
            MAIN,
            ddl::set_table_schema("users")
                .rules([email().build(&MAIN_NAMES).unwrap()])
                .expected_version(3)
                .build(),
        ),
        Case::operation(
            "set_table_schema with the other constraints",
            r#"{
                "set_table_schema": "users",
                "schema": [
                    {
                        "path": ["tags"],
                        "type": "list",
                        "keyset_safe": true,
                        "len": 3,
                        "min_len": 1,
                        "array_of": "string",
                        "scalar": "text/is_slug",
                        "auto_now": true
                    }
                ]
            }"#,
            MAIN,
            ddl::set_table_schema("users")
                .rules([other_constraints])
                .build(),
        ),
        Case::operation(
            "add_schema_rule",
            r#"{
                "add_schema_rule": "users",
                "repo": "main",
                "rule": {
                    "path": ["address", "zip"],
                    "type": "int",
                    "nullable": true,
                    "unsigned": true,
                    "min": 0,
                    "max": 99999.5,
                    "one_of": [1, "x"],
                    "default": 7,
                    "format": "email",
                    "compare": {
                        "other": ["total"],
                        "op": ">="
                    },
                    "foreign_key": {
                        "ref_table": "cities",
                        "ref_field": "id",
                        "on_delete": "cascade",
                        "on_update": "set_null"
                    },
                    "unique": true,
                    "auto_now_add": true
                }
            }"#,
            MAIN,
            ddl::add_schema_rule("users")
                .rule(every_constraint)
                .build(&MAIN_NAMES)
                .unwrap(),
        ),
        // Null is a default like any other; left out there is none.
        Case::operation(
            "add_schema_rule with the default null",
            r#"{
                "add_schema_rule": "users",
                "rule": {
                    "path": ["email"],
                    "type": "string",
                    "nullable": true,
                    "default": null
                }
            }"#,
            MAIN,
            ddl::add_schema_rule("users")
                .rule(email_or_null)
                .build(&MAIN_NAMES)
                .unwrap(),
        ),
        Case::operation(
            "remove_schema_rule",
            r#"{
                "remove_schema_rule": "users",
                "repo": "second",
                "path": ["address", "city"]
            }"#,
            &[SECOND_NAMES],
            ddl::remove_schema_rule("users", ["address", "city"])
                .repo("second")
                .build(&SECOND_NAMES)
                .unwrap(),
        ),
        Case::operation(
            "get_table_schema",
            r#"{
                "get_table_schema": "users",
                "repo": "main"
            }"#,
            MAIN,
            ddl::get_table_schema("users").build(),
        ),
        Case::operation(
            "get_table_schema without its repository",
            r#"{
                "get_table_schema": "users"
            }"#,
            MAIN,
            ddl::get_table_schema("users").build(),
        ),
    ]
}

fn code() -> Vec<Case> {
    vec![
        Case::operation(
            "create_function",
            r#"{
                "create_function": "text/slug",
                "source": "return 1",
                "replace": true,
                "secret_grants": ["key"],
                "net_grants": ["example.com"],
                "lang": "shamir",
                "hmac": "aa"
            }"#,
            NONE,
            ddl::create_function("text/slug")
                .source("shamir", "return 1")
                .replace()
                .secret_grants(["key"])
                .net_grants(["example.com"])
                .hmac("aa")
                .build()
                .unwrap(),
        ),
        Case::operation(
            "create_function from a module",
            r#"{
                "create_function": "text/slug",
                "wasm": "AQ==",
                "visibility": "public",
                "security": "definer",
                "lang": "wasm",
                "optimize": "never",
                "hmac": "aa"
            }"#,
            NONE,
            ddl::create_function("text/slug")
                .wasm("AQ==")
                .visibility("public")
                .security("definer")
                .lang("wasm")
                .optimize("never")
                .hmac("aa")
                .build()
                .unwrap(),
        ),
        Case::operation(
            "drop_function",
            r#"{
                "drop_function": "text/slug",
                "if_exists": true,
                "hmac": "aa"
            }"#,
            NONE,
            ddl::drop_function("text/slug")
                .if_exists()
                .hmac("aa")
                .build()
                .unwrap(),
        ),
        Case::operation(
            "rename_function",
            r#"{
                "rename_function": "text/slug",
                "to": "text/slug2"
            }"#,
            NONE,
            ddl::rename_function("text/slug", "text/slug2"),
        ),
        Case::operation(
            "describe_function",
            r#"{
                "describe_function": "text/slug"
            }"#,
            NONE,
            ddl::describe_function("text/slug"),
        ),
        Case::operation(
            "export_function",
            r#"{
                "export_function": "text/slug"
            }"#,
            NONE,
            ddl::export_function("text/slug"),
        ),
        Case::operation(
            "check_function",
            r#"{
                "check_function": {
                    "lang": "shamir",
                    "source": "return 1"
                }
            }"#,
            NONE,
            ddl::check_function()
                .source("shamir", "return 1")
                .build()
                .unwrap(),
        ),
        Case::operation(
            "check_function of a module",
            r#"{
                "check_function": {
                    "wasm": "AQ==",
                    "optimize": "now"
                }
            }"#,
            NONE,
            ddl::check_function()
                .wasm("AQ==")
                .optimize("now")
                .build()
                .unwrap(),
        ),
        Case::operation(
            "alter_function",
            r#"{
                "alter_function": "text/slug",
                "optimize": "now"
            }"#,
            NONE,
            ddl::alter_function("text/slug", "now"),
        ),
        Case::operation(
            "create_function_folder",
            r#"{
                "create_function_folder": ["reports", "daily"]
            }"#,
            NONE,
            ddl::create_function_folder(["reports", "daily"]),
        ),
        Case::operation(
            "rename_function_folder",
            r#"{
                "rename_function_folder": ["reports", "daily"],
                "to": ["reports", "old"]
            }"#,
            NONE,
            ddl::rename_function_folder(["reports", "daily"], ["reports", "old"]),
        ),
        Case::operation(
            "create_validator",
            r#"{
                "create_validator": "check",
                "source": "return true",
                "replace": false,
                "lang": "shamir"
            }"#,
            NONE,
            ddl::create_validator("check")
                .source("shamir", "return true")
                .build()
                .unwrap(),
        ),
        Case::operation(
            "create_validator from a module",
            r#"{
                "create_validator": "check",
                "wasm": "AQ==",
                "replace": true,
                "hmac": "aa"
            }"#,
            NONE,
            ddl::create_validator("check")
                .wasm("AQ==")
                .replace()
                .hmac("aa")
                .build()
                .unwrap(),
        ),
        Case::operation(
            "drop_validator",
            r#"{
                "drop_validator": "check",
                "if_exists": true,
                "hmac": "aa"
            }"#,
            NONE,
            ddl::drop_validator("check")
                .if_exists()
                .hmac("aa")
                .build()
                .unwrap(),
        ),
        Case::operation(
            "rename_validator",
            r#"{
                "rename_validator": "check",
                "to": "check2"
            }"#,
            NONE,
            ddl::rename_validator("check", "check2"),
        ),
        Case::operation(
            "bind_validator",
            r#"{
                "bind_validator": "check",
                "db": "app",
                "repo": "main",
                "table": "users",
                "ops": ["insert", "update"],
                "priority": 1600
            }"#,
            MAIN,
            ddl::bind_validator("check", "users")
                .db("app")
                .ops([WriteOp::Insert, WriteOp::Update])
                .priority(1600)
                .build(),
        ),
        Case::operation(
            "unbind_validator",
            r#"{
                "unbind_validator": "check",
                "db": "app",
                "table": "users"
            }"#,
            NONE,
            ddl::unbind_validator("check", "users").db("app").build(),
        ),
        Case::operation(
            "list_validators",
            r#"{
                "list_validators": "users",
                "db": "app",
                "repo": "main"
            }"#,
            MAIN,
            ddl::list_validators("users").db("app").build(),
        ),
    ]
}

fn history() -> Vec<Case> {
    vec![
        Case::operation(
            "interner_dump",
            r#"{
                "interner_dump": "main",
                "since": 2,
                "incarnation": {"$bin": "BwcHBwcHBwcHBwcHBwcHBw"}
            }"#,
            NONE,
            ddl::interner_dump().since(2).incarnation([7; 16]).build(),
        ),
        Case::operation(
            "interner_touch",
            r#"{
                "interner_touch": "main",
                "names": ["email", "age"],
                "incarnation": {"$bin": "BwcHBwcHBwcHBwcHBwcHBw"}
            }"#,
            NONE,
            ddl::interner_touch(["email", "age"])
                .incarnation([7; 16])
                .build(),
        ),
        Case::operation(
            "purge_history",
            r#"{
                "purge_history": "users",
                "repo": "main",
                "scope": {
                    "older_than_age": {
                        "age_secs": 3600
                    }
                },
                "hmac": "aa"
            }"#,
            MAIN,
            ddl::purge_history("users", PurgeScope::OlderThanAge { age_secs: 3600 })
                .hmac("aa")
                .build()
                .unwrap(),
        ),
        Case::operation(
            "set_retention",
            r#"{
                "set_retention": "users",
                "repo": "main",
                "retention": {
                    "max_age_secs": {"$u64": "9007199254740993"},
                    "min_count": 1
                },
                "hmac": "aa"
            }"#,
            MAIN,
            ddl::set_retention(
                "users",
                Retention {
                    max_age_secs: Some((1 << 53) + 1),
                    max_count: None,
                    min_count: Some(1),
                },
            )
            .hmac("aa")
            .build()
            .unwrap(),
        ),
        Case::operation(
            "changes_since",
            r#"{
                "changes_since": 7,
                "repo": "main",
                "limit": 25,
                "incarnations": true
            }"#,
            MAIN,
            ddl::changes_since(7).limit(25).incarnations().build(),
        ),
        Case::operation(
            "changes_since without its repository",
            r#"{
                "changes_since": 7
            }"#,
            MAIN,
            ddl::changes_since(7).build(),
        ),
    ]
}
