//! Rules an earlier server admitted: a journaled migration that holds them
//! resumes, a new one is refused before anything is journaled.

use shamir_query_builder::batch::Batch;
use shamir_query_builder::dict::FieldResolver;
use shamir_query_builder::{ddl, SchemaMigration};
use shamir_query_types::admin::types::schema_migration::{
    SchemaMigrationBody, SchemaMigrationSubmission,
};
use shamir_query_types::admin::NumDto;
use shamir_query_types::read::receipts::{SchemaReceiptDto, TypedReplyDto};
use shamir_query_types::read::{OpSlot, QueryRecord};
use shamir_types::access::Actor;

use super::super::helpers::{checksum_with, dictionaries_with_fields};
use super::helpers::{
    apply_request, assert_code, empty_predecessor, identity, journal_rows, persistent_owner_db,
    run_apply, str_field, submission_with_fields, OWNER,
};
use crate::shamir_db::dict_scope::field_scope;
use crate::shamir_db::system_store::{FormatEpoch, SchemaMigrationContext};

const FIELDS: [&str; 1] = ["title"];

/// `max` on a string, accepted by earlier servers.
fn legacy_file(resolver: &dyn FieldResolver) -> SchemaMigrationBody {
    let created = ddl::field(["title"])
        .string()
        .max(5)
        .build(resolver)
        .unwrap();
    SchemaMigration::new("old-001", 1, "old rules")
        .op(ddl::create_table("old_rules").schema([created]).build())
        .unwrap()
        .build()
        .unwrap()
}

#[tokio::test]
async fn a_new_migration_with_a_rule_nothing_can_enforce_is_refused_before_the_journal() {
    let (_dir, db) = persistent_owner_db().await;
    let target = identity(&db).await;
    let scope = field_scope(&db, "testdb", "main", &FIELDS).await;
    let resolver = scope.resolver.as_ref();
    let file = legacy_file(resolver);

    let error = run_apply(
        &db,
        apply_request(
            &target,
            empty_predecessor(),
            0,
            submission_with_fields(&file, "main", resolver, &FIELDS),
        ),
    )
    .await
    .expect_err("max does not apply to a string");

    assert_code(error, "bad_schema");
    assert!(journal_rows(&db).await.is_empty());
}

#[tokio::test]
async fn a_journaled_migration_with_such_rules_resumes() {
    let (_dir, db) = persistent_owner_db().await;
    let target = identity(&db).await;
    let scope = field_scope(&db, "testdb", "main", &FIELDS).await;
    let resolver = scope.resolver.as_ref();
    let file = legacy_file(resolver);
    let pins = dictionaries_with_fields(&file, "main", resolver, &FIELDS);
    let checksum = checksum_with(&file, &pins);
    let context = SchemaMigrationContext::new(Actor::System, FormatEpoch::Unknown);
    let generation = db
        .system_store()
        .acquire_schema_migration_fence(
            target,
            0,
            file.metadata.clone(),
            file.clone(),
            checksum,
            false,
            &context,
        )
        .await
        .unwrap();

    let resumed = run_apply(
        &db,
        apply_request(
            &target,
            empty_predecessor(),
            generation,
            SchemaMigrationSubmission::new(&file, checksum),
        ),
    )
    .await
    .expect("the journaled migration resumes");
    assert_eq!(str_field(&resumed, "status"), "applied");

    let mut b = Batch::new();
    b.get_table_schema("gs", ddl::get_table_schema("old_rules"));
    let response = db
        .execute_as(OWNER, "testdb", &b.try_build().unwrap())
        .await
        .unwrap();
    let QueryRecord::TypedReply(reply) = &response.results[&OpSlot(0)].records[0] else {
        panic!("expected a typed reply");
    };
    let TypedReplyDto::SchemaReceipt(SchemaReceiptDto::Get(receipt)) = &**reply else {
        panic!("expected a schema");
    };
    assert_eq!(receipt.schema[0].constraints.max, Some(NumDto::Int(5)));
}
