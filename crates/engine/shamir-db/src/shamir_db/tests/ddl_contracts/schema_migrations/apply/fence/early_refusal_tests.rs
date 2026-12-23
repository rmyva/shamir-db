//! What a run would be refused half way is refused before anything is
//! journaled; a publication naming a table waits for the run to end.

use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl;
use shamir_query_builder::SchemaMigration;
use shamir_query_types::batch::BatchOp;
use shamir_types::access::Actor;
use shamir_types::core::interner::TouchInd;

use super::super::helpers::run_plan;
use super::helpers::{
    apply_request, assert_code, empty_predecessor, identity, journal_rows, persistent_owner_db,
    run_apply_as, submission_with_fields, OWNER,
};
use crate::engine::index::sorted_index_manager::SortedIndexDefinition;
use crate::shamir_db::dict_scope::field_scope;
use crate::ShamirDb;

/// `items` with rules, and an index name two families share.
async fn fixture() -> (tempfile::TempDir, ShamirDb) {
    let (dir, db) = persistent_owner_db().await;
    let scope = field_scope(&db, "testdb", "main", &["a"]).await;
    let rule = ddl::field(["a"])
        .int()
        .build(scope.resolver.as_ref())
        .expect("rule");
    let mut setup = Batch::new();
    setup.scopes([scope.scope.clone()]);
    setup.create_table("items", ddl::create_table("items").schema([rule]));
    db.execute_as(OWNER, "testdb", &setup.try_build().unwrap())
        .await
        .expect("fixture table");
    let table = db.get_table("testdb", "main", "items").await.unwrap();
    table.create_index("shared", &["a"]).await.unwrap();
    let interner = table.interner_for_test().get().await.unwrap();
    let id = |name: &str| match interner.touch_ind(name).unwrap() {
        TouchInd::Exists(key) | TouchInd::New(key) => key.id(),
    };
    let sorted = SortedIndexDefinition::new(id("shared"), vec![id("a")]);
    table
        .sorted_indexes_for_test()
        .register(sorted)
        .await
        .unwrap();
    (dir, db)
}

#[tokio::test]
async fn what_a_run_would_refuse_is_refused_before_anything_is_journaled() {
    let (_dir, db) = fixture().await;
    let target = identity(&db).await;
    let scope = field_scope(&db, "testdb", "main", &["a"]).await;
    let resolver = scope.resolver.as_ref();
    let bogus = ddl::field(["a"])
        .type_tag("bogus_type")
        .build(resolver)
        .expect("rule");
    let long = "t".repeat(300);
    let cases: [(BatchOp, &str); 6] = [
        (
            ddl::alter_function("ghost", "now"),
            "function 'ghost' not found",
        ),
        (
            ddl::rename_validator("ghost", "spirit"),
            "validator 'ghost' not found",
        ),
        (
            ddl::unbind_validator("ghost", "items").db("testdb").build(),
            "validator 'ghost' not found",
        ),
        (ddl::create_table(long.as_str()).build(), "too long"),
        (
            ddl::set_table_schema("items").rules(vec![bogus]).build(),
            "bogus_type",
        ),
        (
            ddl::rename_index("items", "shared", "other").build(),
            "different index families",
        ),
    ];
    for (operation, reason) in cases {
        let migration = SchemaMigration::new("alpha-001", 1, "refused")
            .op(operation)
            .expect("admitted operation")
            .build()
            .expect("test migration body is valid");
        let submitted = submission_with_fields(&migration, "main", resolver, &["a"]);
        let plan = run_plan(
            &db,
            "testdb",
            empty_predecessor(),
            vec![submitted.clone()],
            &target,
        )
        .await
        .expect_err("plan refuses");
        let request = apply_request(&target, empty_predecessor(), 0, submitted);
        let apply = run_apply_as(&db, Actor::System, request)
            .await
            .expect_err("apply refuses");
        for error in [plan, apply] {
            assert!(error.to_string().contains(reason), "{reason}: {error}");
        }
        assert!(journal_rows(&db).await.is_empty(), "{reason}: journaled");
        assert!(db.schema_migration_gate_generation("testdb").is_none());
    }
}

#[tokio::test]
async fn a_scope_naming_a_table_is_refused_while_a_run_holds_the_fence() {
    let (_dir, db) = persistent_owner_db().await;
    db.create_db("other").await.unwrap();
    let publication = |database: &str| {
        // A repository not there yet: the fence alone decides.
        let scope = ddl::repl_scope(database).repo("later").table("items");
        let mut batch = Batch::new();
        batch.op("p", ddl::publication(database).scope(scope.build()));
        batch.try_build().expect("batch")
    };

    let gate = db
        .reserve_schema_migration_gate("testdb")
        .expect("vacant fence");
    let error = db
        .execute("other", &publication("testdb"))
        .await
        .expect_err("a step of the run could not rename the table");
    assert_code(error, "schema_migration_in_progress");
    db.execute("other", &publication("other"))
        .await
        .expect("a table of another database is free");
    drop(gate);

    db.execute("other", &publication("testdb"))
        .await
        .expect("accepted once the run is over");
}
