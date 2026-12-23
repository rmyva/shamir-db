//! A step its handler refuses, having changed nothing, ends the run: the
//! journal records it, the fence is released and a corrected body for the same
//! ordinal continues where the run stopped.

use std::rc::Rc;

use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl;
use shamir_query_builder::write::{doc, insert};
use shamir_query_builder::SchemaMigration;
use shamir_query_types::admin::types::schema_migration::SchemaMigrationBody;
use shamir_query_types::batch::BatchOp;

use super::super::helpers::{context, run_plan};
use super::helpers::{
    apply_request, assert_code, empty_predecessor, identity, persistent_owner_db, run_apply,
    str_field, submission_with_fields, OWNER,
};
use crate::shamir_db::dict_scope::field_scope;
use crate::shamir_db::system_store::{JournalEventKind, SchemaMigrationStep};
use crate::ShamirDb;

fn body(operations: Vec<BatchOp>) -> SchemaMigrationBody {
    let mut migration = SchemaMigration::new("alpha-001", 1, "names");
    for operation in operations {
        migration = migration.op(operation).expect("admitted operation");
    }
    migration.build().expect("test migration body is valid")
}

/// Table `people` of the owner with two rows of the same name.
async fn duplicates(db: &ShamirDb, resolver: &dyn shamir_query_builder::dict::FieldResolver) {
    let scope = field_scope(db, "testdb", "main", &["name"]).await;
    let mut setup = Batch::new();
    setup.create_table("ct", ddl::create_table("people"));
    db.execute_as(OWNER, "testdb", &setup.try_build().unwrap())
        .await
        .expect("fixture table");
    let mut rows = Batch::new();
    rows.scopes([scope.scope.clone()]);
    for alias in ["one", "two"] {
        rows.try_insert(
            alias,
            insert("people").row(doc().set("name", "same").expect("literal field")),
            resolver,
        )
        .expect("insert builds");
    }
    db.execute("testdb", &rows.try_build().unwrap())
        .await
        .expect("fixture rows");
}

#[tokio::test]
async fn a_refused_step_ends_the_run_and_a_corrected_body_continues() {
    let (_dir, db) = persistent_owner_db().await;
    let target = identity(&db).await;
    let scope = field_scope(&db, "testdb", "main", &["name"]).await;
    let resolver = Rc::clone(&scope.resolver);
    duplicates(&db, resolver.as_ref()).await;
    let first = || ddl::create_table("first").build();
    let index = |unique: bool| {
        let builder = ddl::create_index("by_name", "people").field("name");
        let builder = if unique { builder.unique() } else { builder };
        builder.build(resolver.as_ref()).expect("index")
    };
    let refused = body(vec![first(), index(true)]);
    let submitted = submission_with_fields(&refused, "main", resolver.as_ref(), &["name"]);

    let error = run_apply(
        &db,
        apply_request(&target, empty_predecessor(), 0, submitted),
    )
    .await
    .expect_err("a unique index over duplicates is refused");
    let message = error.to_string();
    assert_code(error, "validation");
    assert!(message.contains("operation 1 of 2"), "{message}");

    let history = db
        .system_store()
        .read_schema_migration_history(target)
        .await
        .unwrap();
    let kinds: Vec<JournalEventKind> = history.events.iter().map(|event| event.kind).collect();
    assert_eq!(
        kinds,
        vec![
            JournalEventKind::Started,
            JournalEventKind::OperationIntent,
            JournalEventKind::OperationComplete,
            JournalEventKind::OperationIntent,
            JournalEventKind::Refused,
        ]
    );
    assert!(!history.in_doubt && history.applied.is_empty());
    assert!(db.schema_migration_gate_generation("testdb").is_none());
    assert!(!db.schema_migration_in_doubt("testdb"));
    let mut write = Batch::new();
    write.create_table("w", ddl::create_table("after"));
    db.execute_as(OWNER, "testdb", &write.try_build().unwrap())
        .await
        .expect("the database accepts writes");

    // The corrected body keeps the applied operation: it is not run again.
    let corrected = body(vec![first(), index(false)]);
    let submitted = submission_with_fields(&corrected, "main", resolver.as_ref(), &["name"]);
    run_plan(
        &db,
        "testdb",
        empty_predecessor(),
        vec![submitted.clone()],
        &target,
    )
    .await
    .expect("plan does not judge the applied operation again");
    let applied = run_apply(
        &db,
        apply_request(&target, empty_predecessor(), 2, submitted),
    )
    .await
    .expect("the corrected body applies");

    assert_eq!(str_field(&applied, "status"), "applied");
    let instance = db.get_db("testdb").unwrap();
    assert!(instance.has_table("main", "first"));
    let people = instance.get_table("main", "people").await.unwrap();
    assert!(people.index_exists("by_name").await);
}

/// The same on the resume path: the intent is durable, the step never ran.
#[tokio::test]
async fn a_resumed_step_that_is_refused_ends_the_run_too() {
    let (_dir, db) = persistent_owner_db().await;
    let target = identity(&db).await;
    let scope = field_scope(&db, "testdb", "main", &["name"]).await;
    let resolver = scope.resolver.as_ref();
    duplicates(&db, resolver).await;
    let migration = body(vec![ddl::create_index("by_name", "people")
        .field("name")
        .unique()
        .build(resolver)
        .expect("index")]);
    let submitted = submission_with_fields(&migration, "main", resolver, &["name"]);
    let store = db.system_store();
    let generation = store
        .acquire_schema_migration_fence(
            target,
            0,
            migration.metadata.clone(),
            migration.clone(),
            submitted.checksum,
            false,
            &context(),
        )
        .await
        .unwrap();
    store
        .append_schema_migration_event(
            target,
            generation,
            migration.metadata.clone(),
            submitted.checksum,
            SchemaMigrationStep {
                kind: JournalEventKind::OperationIntent,
                operation_index: Some(0),
                evidence: Some("pre_state=absent".to_string()),
            },
            &context(),
        )
        .await
        .unwrap();

    let error = run_apply(
        &db,
        apply_request(&target, empty_predecessor(), generation, submitted),
    )
    .await
    .expect_err("refused on resume");

    assert_code(error, "validation");
    let history = db
        .system_store()
        .read_schema_migration_history(target)
        .await
        .unwrap();
    assert_eq!(
        history.events.last().map(|event| event.kind),
        Some(JournalEventKind::Refused)
    );
    assert!(!history.in_doubt);
    assert!(!db.schema_migration_in_doubt("testdb"));
}

/// A corrected body cut short while it records what the refused run had done:
/// the resume does not run the rest of those operations as new ones.
#[tokio::test]
async fn a_resume_remembers_every_operation_of_the_refused_run() {
    let (_dir, db) = persistent_owner_db().await;
    let target = identity(&db).await;
    let scope = field_scope(&db, "testdb", "main", &["name"]).await;
    let resolver = scope.resolver.as_ref();
    duplicates(&db, resolver).await;
    let steps = |unique: bool| {
        let index = ddl::create_index("by_name", "people").field("name");
        let index = if unique { index.unique() } else { index };
        body(vec![
            ddl::create_table("first").build(),
            ddl::create_table("second").build(),
            index.build(resolver).expect("index"),
        ])
    };
    let submitted = submission_with_fields(&steps(true), "main", resolver, &["name"]);
    run_apply(
        &db,
        apply_request(&target, empty_predecessor(), 0, submitted),
    )
    .await
    .expect_err("a unique index over duplicates is refused");

    let corrected = steps(false);
    let submitted = submission_with_fields(&corrected, "main", resolver, &["name"]);
    let store = db.system_store();
    let history = store.read_schema_migration_history(target).await.unwrap();
    let recorded = history.refused.expect("a refused run").completed;
    assert_eq!(recorded.len(), 2);
    let generation = store
        .acquire_schema_migration_fence(
            target,
            2,
            corrected.metadata.clone(),
            corrected.clone(),
            submitted.checksum,
            false,
            &context(),
        )
        .await
        .unwrap();
    for (kind, evidence) in [
        (JournalEventKind::OperationIntent, recorded[0].clone()),
        (
            JournalEventKind::OperationComplete,
            Some("table present".to_string()),
        ),
    ] {
        store
            .append_schema_migration_event(
                target,
                generation,
                corrected.metadata.clone(),
                submitted.checksum,
                SchemaMigrationStep {
                    kind,
                    operation_index: Some(0),
                    evidence,
                },
                &context(),
            )
            .await
            .unwrap();
    }

    let applied = run_apply(
        &db,
        apply_request(&target, empty_predecessor(), generation, submitted),
    )
    .await
    .expect("the second table is not created again");

    assert_eq!(str_field(&applied, "status"), "applied");
    let instance = db.get_db("testdb").unwrap();
    assert!(instance.has_table("main", "first") && instance.has_table("main", "second"));
}
