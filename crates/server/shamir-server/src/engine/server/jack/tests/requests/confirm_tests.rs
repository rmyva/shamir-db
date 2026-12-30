//! The word `confirm`: where it becomes a tag, where it is taken away, and what
//! is refused.

use shamir_collections::TMap;
use shamir_query_builder::ddl;
use shamir_query_named::parse_with_draft;
use shamir_query_types::admin::types::schema_migration::{
    SchemaMigrationAdminOp, SchemaMigrationOp,
};
use shamir_query_types::batch::{BatchOp, BatchRequest, BatchTreeVisitor, ForEachOp, SubBatchOp};
use shamir_query_types::filter::FilterValue;
use shamir_query_types::hmac::{
    canonical_batch_op, canonical_db_request, supplied_hmac, verify_tag_hex,
};
use shamir_query_types::read::BindingSlot;
use shamir_query_types::wire::DbRequest;

use super::super::support::{assert_not_applied, JackServer};
use crate::engine::server::jack::request::confirm;

const KEY: [u8; 32] = [0x5a; 32];

fn drop_users(hmac: &str) -> String {
    format!(r#"{{"gone": {{"drop_table": "users", "repo": "main"{hmac}}}}}"#)
}

#[tokio::test]
async fn a_destructive_operation_needs_the_word() {
    let server = JackServer::start().await;
    let root = server.caller("root", true).await;

    let reply = root.batch(&drop_users("")).await;
    assert_eq!(reply["kind"], "error", "{reply}");
    assert_eq!(reply["code"], "hmac_required", "{reply}");

    // A tag made elsewhere is no confirmation here.
    let reply = root.batch(&drop_users(r#", "hmac": "cafe""#)).await;
    assert_not_applied(&reply, "hmac_mismatch");
    let message = reply["message"].as_str().expect("a message");
    assert!(message.contains("\"confirm\""), "{reply}");
    let repo = || {
        server
            .shamir
            .get_db("app")
            .unwrap()
            .get_repo("main")
            .unwrap()
    };
    assert!(repo().has_table("users"));

    let reply = root.batch(&drop_users(r#", "hmac": "confirm""#)).await;
    assert_eq!(reply["kind"], "batch", "{reply}");
    assert!(!repo().has_table("users"));

    server.stop().await;
}

/// Without the word the batch is refused before its new names are registered.
#[tokio::test]
async fn an_unconfirmed_batch_registers_no_name() {
    let server = JackServer::start().await;
    let root = server.caller("root", true).await;
    let reply = root
        .batch(
            r#"{
                "add": {"insert_into": "notes", "values": [{"unused_name": 1}]},
                "gone": {"drop_table": "users", "repo": "main"}
            }"#,
        )
        .await;
    assert_eq!(reply["code"], "hmac_required", "{reply}");
    assert!(server.registered(&["unused_name"]).await.is_empty());
    server.stop().await;
}

#[tokio::test]
async fn the_word_counts_in_nested_batches_and_loops() {
    let server = JackServer::start().await;
    let root = server.caller("root", true).await;
    let nested = |word: &str| {
        format!(
            r#"{{
                "inner": {{
                    "batch": {{
                        "id": 1,
                        "queries": {{"gone": {{"drop_table": "users", "repo": "main"{word}}}}}
                    }}
                }}
            }}"#
        )
    };
    let reply = root.batch(&nested("")).await;
    assert_eq!(reply["code"], "hmac_required", "{reply}");
    let reply = root.batch(&nested(r#", "hmac": "confirm""#)).await;
    assert_eq!(reply["kind"], "batch", "{reply}");
    server.stop().await;
}

#[tokio::test]
async fn an_account_request_takes_the_word_too() {
    let server = JackServer::start().await;
    let root = server.caller("root", true).await;
    server.user("bob", false);
    let promote =
        |hmac: &str| format!(r#"{{"op": "set_superuser", "user": "bob", "on": true{hmac}}}"#);
    let reply = root.ask(&promote("")).await;
    assert_eq!(reply["code"], "hmac_required", "{reply}");
    let reply = root.ask(&promote(r#", "hmac": "yes""#)).await;
    assert_not_applied(&reply, "hmac_mismatch");
    let reply = root.ask(&promote(r#", "hmac": "confirm""#)).await;
    assert_eq!(reply["kind"], "superuser_set", "{reply}");
    server.stop().await;
}

fn batch_of(ops: Vec<BatchOp>) -> DbRequest {
    let mut batch = shamir_query_builder::batch::Batch::new();
    for (index, op) in ops.into_iter().enumerate() {
        batch.op(format!("op{index}"), op);
    }
    DbRequest::Execute {
        query_version: 5,
        db: "app".to_owned(),
        batch: batch.try_build().expect("batch"),
    }
}

fn drop_op(hmac: &str) -> BatchOp {
    ddl::drop_table("users")
        .hmac(hmac)
        .build()
        .expect("operation")
}

fn body_of(ops: Vec<BatchOp>) -> BatchRequest {
    let DbRequest::Execute { batch, .. } = batch_of(ops) else {
        unreachable!("built as a batch");
    };
    batch
}

/// The tag is the one the server computes itself, at every depth.
#[test]
fn the_word_becomes_the_tag_the_server_verifies() {
    let nested = BatchOp::Batch(SubBatchOp {
        batch: body_of(vec![drop_op("confirm")]),
        bind: TMap::default(),
    });
    let looped = BatchOp::ForEach(ForEachOp {
        over: FilterValue::Array(Vec::new()),
        bind_row: BindingSlot(0),
        batch: body_of(vec![drop_op("confirm"), nested.clone()]),
    });
    let mut request = batch_of(vec![drop_op("confirm"), nested, looped]);
    confirm(&mut request, &KEY).expect("confirmed");
    let DbRequest::Execute { db, batch, .. } = &request else {
        unreachable!("built as a batch");
    };
    let mut tagged = 0;
    for visit in BatchTreeVisitor::new(&batch.queries).filter(|visit| visit.body_depth().is_none())
    {
        let op = &visit.entry.op;
        let canonical = canonical_batch_op(db, op).expect("gated");
        let tag = supplied_hmac(op).expect("a tag");
        assert!(verify_tag_hex(&KEY, &canonical, tag), "{op:?}");
        tagged += 1;
    }
    assert_eq!(tagged, 4);

    let mut kick = DbRequest::KickSessions {
        user: "bob".to_owned(),
        session: None,
        hmac: Some("confirm".to_owned()),
    };
    confirm(&mut kick, &KEY).expect("confirmed");
    let canonical = canonical_db_request(&kick).expect("gated");
    let DbRequest::KickSessions {
        hmac: Some(tag), ..
    } = &kick
    else {
        panic!("no tag: {kick:?}");
    };
    assert!(verify_tag_hex(&KEY, &canonical, tag));
}

/// The server asks for no tag here, so it gets none, and not the word either.
#[test]
fn the_word_is_not_passed_on_where_no_tag_is_expected() {
    let create = ddl::create_validator("v")
        .source("shamir", "a source")
        .hmac("confirm")
        .build()
        .expect("operation");
    let mut request = batch_of(vec![create]);
    confirm(&mut request, &KEY).expect("nothing to refuse");
    let DbRequest::Execute { batch, .. } = &request else {
        unreachable!("built above");
    };
    let op = &batch.queries.values().next().expect("one").op;
    assert_eq!(supplied_hmac(op), None);
}

/// No operation of the request is run when one has another value.
#[test]
fn any_other_value_is_refused() {
    for hmac in ["", "Confirm", "confirm ", "00"] {
        let mut request = batch_of(vec![drop_op("confirm"), drop_op(hmac)]);
        assert!(confirm(&mut request, &KEY).is_err(), "{hmac:?}");
    }
}

/// A migration takes no tag, and the server refuses a gated operation in it. The
/// word is still not passed on, and another value is still refused.
#[test]
fn a_migration_gets_neither_the_word_nor_a_tag() {
    let migrate = |hmac: &str| {
        let text = format!(
            r#"{{
                "op": "execute",
                "query_version": 5,
                "db": "app",
                "batch": {{
                    "id": 1,
                    "queries": {{
                        "migrate": {{
                            "application_schema": true,
                            "operation": "apply_application_schema_migration",
                            "payload": {{
                                "protocol_version": 1,
                                "target": {{"database_identity": "8DfbjXLth7APvt3qQPgtf"}},
                                "expected_predecessor": {{
                                    "ordinal": 0,
                                    "checksum": {{
                                        "$bin": "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"
                                    }}
                                }},
                                "expected_fence_generation": 4,
                                "migration": {{
                                    "metadata": {{
                                        "id": "m1",
                                        "ordinal": 1,
                                        "display_name": "first",
                                        "canonical_version": 1
                                    }},
                                    "function_dependencies": [],
                                    "operations": [
                                        {{
                                            "operation": "drop_table",
                                            "payload": {{
                                                "drop_table": "users",
                                                "repo": "main",
                                                "hmac": "{hmac}"
                                            }}
                                        }}
                                    ],
                                    "checksum": {{
                                        "$bin": "BQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQUFBQU"
                                    }}
                                }}
                            }}
                        }}
                    }}
                }}
            }}"#
        );
        let (_, request) = parse_with_draft(text.as_bytes()).unwrap_or_else(|e| panic!("{e}"));
        request
    };
    let mut request = migrate("confirm");
    confirm(&mut request, &KEY).expect("nothing to refuse");
    let DbRequest::Execute { batch, .. } = &request else {
        unreachable!("written above");
    };
    let op = &batch.queries.values().next().expect("one").op;
    let BatchOp::ApplicationSchema(SchemaMigrationAdminOp::ApplyApplicationSchemaMigration(apply)) =
        op
    else {
        panic!("no migration: {op:?}");
    };
    let SchemaMigrationOp::DropTable(dropped) = &apply.migration.operations[0] else {
        panic!("another operation: {apply:?}");
    };
    assert_eq!(dropped.hmac, None);

    assert!(confirm(&mut migrate("00"), &KEY).is_err());
}
