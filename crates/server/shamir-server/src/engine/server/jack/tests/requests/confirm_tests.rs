//! The word `confirm`: where it becomes a tag, where it is taken away, and what
//! is refused.

use serde_json::Value;
use shamir_collections::TMap;
use shamir_db::access::{principal64, Actor};
use shamir_query_builder::ddl;
use shamir_query_named::server::{parse_with_draft, requests_with_hmac};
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
use shamir_types::access::{ResourceMeta, ResourcePath};

use super::super::support::{apply_a_drop, assert_not_applied, seed_of, JackServer};
use crate::engine::server::jack::request::{confirm, Unconfirmed};

const KEY: [u8; 32] = [0x5a; 32];

/// One answer is enough: it says what to add, to what, and where that stands.
fn assert_unconfirmed(reply: &Value, operation: &str) {
    assert_not_applied(reply, "hmac_required");
    assert_eq!(reply["retryable"], false, "{reply}");
    assert_eq!(
        reply["message"],
        format!(r#"not confirmed: add "hmac": "confirm" to {operation}"#)
    );
}

fn drop_users(hmac: &str) -> String {
    format!(r#"{{"gone": {{"drop_table": "users", "repo": "main"{hmac}}}}}"#)
}

#[tokio::test]
async fn a_destructive_operation_needs_the_word() {
    let server = JackServer::start().await;
    let root = server.caller("root", true).await;

    let reply = root.batch(&drop_users("")).await;
    assert_unconfirmed(
        &reply,
        r#"drop_table database "app", repository "main", table "users" at $.batch.queries.gone"#,
    );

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
    assert_unconfirmed(
        &reply,
        r#"drop_table database "app", repository "main", table "users" at $.batch.queries.gone"#,
    );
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
    assert_unconfirmed(
        &reply,
        r#"drop_table database "app", repository "main", table "users" at $.batch.queries.inner.batch.queries.gone"#,
    );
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
    assert_unconfirmed(&reply, r#"set_superuser user "bob", on true at $"#);
    // The word is no help to anyone else, so it is not asked for.
    let alice = server.caller("alice", false).await;
    let reply = alice.ask(&promote("")).await;
    assert_eq!(reply["code"], "permission_denied", "{reply}");
    let reply = root.ask(&promote(r#", "hmac": "yes""#)).await;
    assert_not_applied(&reply, "hmac_mismatch");
    let reply = root.ask(&promote(r#", "hmac": "confirm""#)).await;
    assert_eq!(reply["kind"], "superuser_set", "{reply}");
    server.stop().await;
}

/// With the word or without it the answer is the same: the operation has to
/// leave the migration.
#[tokio::test]
async fn a_migration_that_drops_something_is_told_to_send_it_by_itself() {
    let server = JackServer::start().await;
    let root = server.caller("root", true).await;
    for hmac in ["", r#", "hmac": "confirm""#] {
        let reply = root.ask(&apply_a_drop(hmac)).await;
        assert_not_applied(&reply, "hmac_required");
        assert_eq!(reply["retryable"], false, "{reply}");
        let message = reply["message"].as_str().expect("a message");
        assert!(message.contains("in a batch of its own"), "{message}");
        assert!(message.contains(r#""hmac": "confirm""#), "{message}");
        assert!(
            message
                .ends_with(
                    r#"drop_table database "app", repository "main", table "users" at $.batch.queries.migrate.payload.migration.operations[0]"#,
                ),
            "{message}"
        );
    }
    server.stop().await;
}

/// Sending the drop by itself is no help without the right to migrate.
#[tokio::test]
async fn a_migration_is_refused_for_the_missing_right_first() {
    let server = JackServer::start().await;
    let alice_id = server.user("alice", false);
    server.enroll("alice", seed_of("alice"));
    let alice = server.client(seed_of("alice")).await;
    let refused = alice.ask(&apply_a_drop("")).await;
    assert_eq!(refused["code"], "access_denied", "{refused}");
    assert_eq!(refused["outcome"], "not_applied", "{refused}");

    // The owner of the database may migrate it, so the drop is what is wrong.
    let owned = ResourceMeta {
        owner: Actor::User(principal64(alice_id)),
        ..ResourceMeta::open()
    };
    server
        .set_mode(&ResourcePath::database("app"), &owned)
        .await;
    let refused = alice.ask(&apply_a_drop("")).await;
    assert_not_applied(&refused, "hmac_required");
    server.stop().await;
}

/// A request of the wire that takes a tag has to be known where the tag is made
/// and where it is missed.
#[test]
fn every_request_with_a_tag_is_known_to_both_lists() {
    let requests = [
        ("create_scram_user", r#""name": "bob", "password": "pw""#),
        ("set_superuser", r#""user": "bob", "on": true"#),
        ("set_replicator", r#""user": "bob", "on": true"#),
        ("kick_sessions", r#""user": "bob", "session": null"#),
    ];
    let known = requests.map(|(op, _)| op);
    assert_eq!(requests_with_hmac().expect("the wire"), known);
    for (op, members) in requests {
        let read = |hmac: &str| {
            let text = format!(r#"{{"op": "{op}", {members}{hmac}}}"#);
            parse_with_draft(text.as_bytes()).unwrap_or_else(|e| panic!("{e}: {text}"))
        };
        let (named, draft) = read("");
        assert!(Unconfirmed::of(&named, &draft, true).is_some(), "{op}");

        let (named, mut draft) = read(r#", "hmac": "confirm""#);
        confirm(&mut draft, &KEY).unwrap_or_else(|e| panic!("{op}: {e:?}"));
        assert!(Unconfirmed::of(&named, &draft, true).is_none(), "{op}");
        // It is a tag now and the word no longer.
        assert!(confirm(&mut draft, &KEY).is_err(), "{op}");
    }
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
        let text = apply_a_drop(&format!(r#", "hmac": "{hmac}""#));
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
