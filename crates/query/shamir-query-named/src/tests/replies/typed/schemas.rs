//! Tables, their buffers and the dictionary of field names.

use shamir_query_types::admin::types::{
    CompareDto, ConstraintsDto, DictionaryReceipt, DictionaryTouchReceipt, FieldRuleDto, FkAction,
    ForeignKeyDto, NumDto,
};
use shamir_query_types::admin::{BufferConfigDto, Retention};
use shamir_query_types::filter::{FilterValue, FnCall};
use shamir_query_types::read::receipts::{
    BufferConfigOpKind, BufferConfigReceipt, DescribeTableReceipt, SchemaIndexEntry,
    ValidatorBindingDto,
};
use shamir_query_types::read::{IdPath, TypedReplyDto};
use shamir_query_types::write::DVal;

use super::receipts::{shared, text, written, Typed};
use crate::tests::cases::MAIN_NAMES;
use crate::tests::replies::support::batch_with_record;

fn path(names: &[&str]) -> IdPath {
    IdPath::new(names.iter().map(|name| MAIN_NAMES.field(name)).collect()).unwrap()
}

/// A rule with every constraint.
fn full_rule() -> FieldRuleDto {
    let key = [(MAIN_NAMES.field("zip"), DVal::Int(1))];
    FieldRuleDto {
        path: path(&["address", "city"]),
        r#type: text("int"),
        constraints: ConstraintsDto {
            required: Some(true),
            nullable: Some(false),
            unsigned: Some(true),
            min: Some(NumDto::Int(1)),
            max: Some(NumDto::F64(5.0)),
            len: Some(2),
            max_len: Some(3),
            min_len: Some(4),
            one_of: Some(vec![
                DVal::Uint(u64::MAX),
                DVal::Map(key.into_iter().collect()),
            ]),
            default: Some(FilterValue::FnCall {
                call: FnCall::Simple(text("NOW")),
            }),
            array_of: Some(text("int")),
            scalar: Some(text("u8")),
            format: Some(text("email")),
            compare: Some(CompareDto {
                other: path(&["age"]),
                op: text(">"),
            }),
            foreign_key: Some(ForeignKeyDto {
                ref_table: text("orders"),
                ref_field: path(&["id"]),
                on_delete: FkAction::Cascade,
                on_update: FkAction::NoAction,
            }),
            unique: Some(true),
            auto_now: true,
            auto_now_add: true,
        },
        keyset_safe: true,
    }
}

/// A table with a rule that has every constraint.
pub(in crate::tests::replies) fn ruled_table() -> DescribeTableReceipt {
    DescribeTableReceipt {
        table: text("users"),
        repo: text("main"),
        schema: vec![full_rule()],
        schema_version: 1,
        indexes: vec![SchemaIndexEntry {
            name: text("i"),
            unique: false,
            kind: None,
        }],
        validators: vec![ValidatorBindingDto {
            validator_id: text("v"),
            priority: 1,
        }],
        retention: Some(Some(Retention {
            max_age_secs: Some(1),
            max_count: Some(2),
            min_count: Some(3),
        })),
        buffer: Some(Some(BufferConfigDto {
            max_bytes: 4,
            max_entries: 5,
            ttl_ms: Some(6),
        })),
        owner: Some(None),
        group: None,
        mode: None,
    }
}

pub(super) fn schemas() -> Vec<Typed> {
    vec![
        shared(
            "typed-reply-schema-get-receipt",
            r#"{"get_table_schema": "t"}"#,
            r#"{
                "get_table_schema": "t",
                "repo": "r",
                "schema": [],
                "schema_version": 1
            }"#,
        ),
        shared(
            "typed-reply-schema-set-receipt",
            r#"{"set_table_schema": "users", "schema": []}"#,
            r#"{
                "set_table_schema": "users",
                "repo": "main",
                "ok": true,
                "schema_version": 3
            }"#,
        ),
        shared(
            "typed-reply-schema-add-receipt",
            r#"{"add_schema_rule": "users", "rule": {"path": ["age"], "type": "int"}}"#,
            r#"{
                "add_schema_rule": "users",
                "repo": "main",
                "ok": true,
                "schema_version": 3
            }"#,
        ),
        shared(
            "typed-reply-schema-remove-receipt",
            r#"{"remove_schema_rule": "users", "path": ["age"]}"#,
            r#"{
                "remove_schema_rule": "users",
                "repo": "main",
                "ok": true,
                "schema_version": 4,
                "removed": true
            }"#,
        ),
        Typed {
            // {18: {0: 52, 1: {0: nil, 1: nil, 3: 3}}}
            name: "a schema receipt that leaves the table to the request",
            entry: r#"{"set_table_schema": "users", "schema": []}"#,
            reply: batch_with_record(&[0x81, 0x12, 0x82, 0, 0x34, 1, 0x83, 0, 0xc0, 1, 0xc0, 3, 3]),
            expected: r#"{"set_table_schema": "users", "schema_version": 3}"#,
        },
        shared(
            "typed-reply-list-indexes-receipt",
            r#"{"list": "indexes", "table": "users"}"#,
            r#"{
                "indexes": [{"name": "i", "unique": true}],
                "table": "users",
                "repo": "main"
            }"#,
        ),
        shared(
            "typed-reply-describe-table-receipt",
            r#"{"describe_table": "t"}"#,
            r#"{
                "describe_table": "t",
                "repo": "r",
                "schema": [],
                "schema_version": 1,
                "indexes": [{"name": "i", "unique": true}],
                "validators": []
            }"#,
        ),
        shared(
            "typed-reply-describe-table-full",
            r#"{"describe_table": "t"}"#,
            r#"{
                "describe_table": "t",
                "repo": "main",
                "schema": [{"path": ["id"], "type": "string", "required": true}],
                "schema_version": 2,
                "indexes": [{"name": "i", "unique": false, "kind": "btree"}],
                "validators": [{"validator_id": "v", "priority": 1000}],
                "retention": {"max_count": 100},
                "buffer": {"max_bytes": 1048576, "max_entries": 500},
                "owner": "alice",
                "group": "staff",
                "mode": 448
            }"#,
        ),
        written(
            "a table with a rule that has every constraint",
            r#"{"describe_table": "users"}"#,
            TypedReplyDto::DescribeTable(ruled_table()),
            r#"{
                "describe_table": "users",
                "repo": "main",
                "schema": [
                    {
                        "path": ["address", "city"],
                        "type": "int",
                        "keyset_safe": true,
                        "required": true,
                        "nullable": false,
                        "unsigned": true,
                        "min": 1,
                        "max": {"$f64": "5"},
                        "len": 2,
                        "max_len": 3,
                        "min_len": 4,
                        "one_of": [{"$u64": "18446744073709551615"}, {"zip": 1}],
                        "default": {"$fn": "NOW"},
                        "array_of": "int",
                        "scalar": "u8",
                        "format": "email",
                        "compare": {"other": ["age"], "op": ">"},
                        "foreign_key": {
                            "ref_table": "orders",
                            "ref_field": "id",
                            "on_delete": "cascade",
                            "on_update": "no_action"
                        },
                        "unique": true,
                        "auto_now": true,
                        "auto_now_add": true
                    }
                ],
                "schema_version": 1,
                "indexes": [{"name": "i", "unique": false}],
                "validators": [{"validator_id": "v", "priority": 1}],
                "retention": {"max_age_secs": 1, "max_count": 2, "min_count": 3},
                "buffer": {"max_bytes": 4, "max_entries": 5, "ttl_ms": 6},
                "owner": null
            }"#,
        ),
    ]
}

pub(super) fn buffers() -> Vec<Typed> {
    let config = |op_kind: BufferConfigOpKind| {
        TypedReplyDto::BufferConfig(BufferConfigReceipt {
            config: Some(None),
            op_kind,
            table: text("t"),
            repo: text("main"),
        })
    };
    vec![
        shared(
            "typed-reply-buffer-config-accept",
            r#"{
                "set_buffer_config": "t",
                "config": {"max_bytes": 1024, "max_entries": 2}
            }"#,
            r#"{
                "config": {"max_bytes": 1024, "max_entries": 2},
                "set_buffer_config": "t",
                "repo": "r"
            }"#,
        ),
        written(
            "a buffer that was altered",
            r#"{"alter_buffer_config": "t", "patch": {"max_bytes": 1}}"#,
            config(BufferConfigOpKind::Alter),
            r#"{
                "config": null,
                "alter_buffer_config": "t",
                "repo": "main"
            }"#,
        ),
        written(
            "a buffer that was asked for",
            r#"{"get_buffer_config": "t"}"#,
            config(BufferConfigOpKind::Get),
            r#"{
                "config": null,
                "table": "t",
                "repo": "main"
            }"#,
        ),
    ]
}

pub(super) fn dictionaries() -> Vec<Typed> {
    let touch = r#"{
        "interner_touch": "main",
        "names": ["city", "zip"],
        "incarnation": {"$bin": "BwcHBwcHBwcHBwcHBwcHBw"}
    }"#;
    vec![
        shared(
            "typed-reply-dictionary-dump-receipt",
            r#"{"interner_dump": "main"}"#,
            r#"{
                "interner_dump": "main",
                "incarnation": {"$bin": "AAECAwQFBgcICQoLDA0ODw"},
                "epoch": 2,
                "entries": [[1, "id"], [2, "name"]]
            }"#,
        ),
        written(
            "names that were registered",
            touch,
            TypedReplyDto::DictionaryReceipt(DictionaryReceipt::Touch(DictionaryTouchReceipt {
                incarnation: [7; 16],
                observed_high: 9,
                ids: vec![300, 1 << 60],
            })),
            r#"{
                "interner_touch": "main",
                "incarnation": {"$bin": "BwcHBwcHBwcHBwcHBwcHBw"},
                "epoch": 9,
                "mappings": [["city", 300], ["zip", {"$i64": "1152921504606846976"}]]
            }"#,
        ),
    ]
}
