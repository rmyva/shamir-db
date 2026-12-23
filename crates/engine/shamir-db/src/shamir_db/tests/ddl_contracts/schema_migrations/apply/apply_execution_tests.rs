//! Server-side tests for the EXECUTION half of application-schema APPLY
//! (R1c step 2b-3a): the fenced, journaled run of a multi-operation
//! migration, the applied-ordinal retry no-op, and the resumable journal
//! left behind by a failed postcondition.

use crate::shamir_db::dict_scope::field_scope;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl;
use shamir_query_builder::SchemaMigration;
use shamir_query_types::admin::types::schema_migration::SchemaMigrationBody;
use shamir_query_types::batch::BatchOp;

use super::super::helpers::{checksum, context, run_plan};
use super::helpers::{
    apply_request, assert_code, empty_predecessor, field, identity, journal_rows,
    persistent_owner_db, run_apply, str_field, submission, submission_with_fields, OWNER,
};
use crate::engine::repo::repo_types::BoxRepoFactory;
use crate::engine::repo::RepoConfig;
use crate::shamir_db::system_store::{JournalEventKind, SchemaMigrationStep};
use crate::ShamirDb;
use shamir_query_builder::write::{doc, insert};
use shamir_types::access::{ResourceMeta, ResourcePath};

/// A two-operation migration body: create a table, then an index on it.
fn multi_op_body(scope: &dyn shamir_query_builder::dict::FieldResolver) -> SchemaMigrationBody {
    let create = ddl::create_table("items_1").build();
    let index = ddl::create_index("ix_items_name", "items_1")
        .field("name")
        .build(scope)
        .unwrap();
    SchemaMigration::new("alpha-001", 1, "multi operation migration")
        .op(create)
        .expect("typed create-table operation is admitted")
        .op(index)
        .expect("typed create-index operation is admitted")
        .build()
        .expect("test migration body is valid")
}

async fn create_table(db: &ShamirDb, name: &str) {
    let mut b = Batch::new();
    b.op("ct", ddl::create_table(name).build());
    let request = b.try_build().unwrap();
    db.execute("testdb", &request).await.unwrap();
}

#[tokio::test]
async fn apply_runs_a_multi_operation_migration_journals_the_full_sequence_and_creates_the_objects()
{
    let (_dir, db) = persistent_owner_db().await;
    let target = identity(&db).await;
    let scope = field_scope(&db, "testdb", "main", &["name"]).await;
    let migration = multi_op_body(scope.resolver.as_ref());

    let value = run_apply(
        &db,
        apply_request(
            &target,
            empty_predecessor(),
            0,
            submission_with_fields(&migration, "main", scope.resolver.as_ref(), &["name"]),
        ),
    )
    .await
    .expect("the owner's apply of a valid migration is admitted and executes");

    // The wire result reports the applied migration under the fence.
    assert_eq!(str_field(&value, "status"), "applied");
    assert_eq!(str_field(&value, "migration_id"), "alpha-001");
    assert_eq!(field(&value, "ordinal").as_i64(), Some(1));
    assert_eq!(field(&value, "fence_generation").as_i64(), Some(1));
    assert!(value.get("applied_at_unix_micros").is_some());

    // Journal sequence: started → intent/complete per operation → applied →
    // fence released.
    let history = db
        .system_store()
        .read_schema_migration_history(target)
        .await
        .unwrap();
    let kinds: Vec<JournalEventKind> = history.events.iter().map(|e| e.kind).collect();
    assert_eq!(
        kinds,
        vec![
            JournalEventKind::Started,
            JournalEventKind::OperationIntent,
            JournalEventKind::OperationComplete,
            JournalEventKind::OperationIntent,
            JournalEventKind::OperationComplete,
            JournalEventKind::Applied,
            JournalEventKind::FenceReleased,
        ],
        "journal sequence: {kinds:?}"
    );
    assert_eq!(history.events.len(), 7);
    assert_eq!(history.events[0].body.as_ref(), Some(&migration));
    assert_eq!(
        history.events[0].checksum,
        super::super::helpers::checksum(&migration)
    );
    assert_eq!(history.events[1].operation_index, Some(0));
    assert_eq!(history.events[3].operation_index, Some(1));
    assert_eq!(history.applied.len(), 1);
    assert_eq!(history.applied[0].fence_generation, 1);
    assert!(history.unresolved.is_empty());
    assert!(!history.in_doubt);

    // The objects exist: the created table and its created index.
    let instance = db.get_db("testdb").unwrap();
    assert!(instance.has_table("main", "items_1"));
    let table = instance.get_table("main", "items_1").await.unwrap();
    assert!(table.any_index_exists("ix_items_name").await);

    // The in-process gate was released with the durable fence.
    assert!(db.schema_migration_gate_generation("testdb").is_none());
}

#[tokio::test]
async fn retry_of_an_applied_migration_is_a_noop_returning_the_stored_applied_result() {
    let (_dir, db) = persistent_owner_db().await;
    let target = identity(&db).await;
    let migration = super::super::helpers::body("alpha-001", 1);
    let request = apply_request(&target, empty_predecessor(), 0, submission(&migration));

    let first = run_apply(&db, request.clone())
        .await
        .expect("the first apply executes the migration");
    assert_eq!(str_field(&first, "status"), "applied");

    let before = journal_rows(&db).await;
    let second = run_apply(&db, request)
        .await
        .expect("the retry is admitted as a durable no-op");

    // The no-op result echoes the STORED applied outcome: same status,
    // applied time, fence generation and checksum as the first run.
    for key in [
        "status",
        "migration_id",
        "applied_at_unix_micros",
        "fence_generation",
        "checksum",
    ] {
        assert_eq!(field(&first, key), field(&second, key), "field {key}");
    }

    // And it wrote nothing: the journal is byte-identical.
    assert_eq!(journal_rows(&db).await, before, "no-op must write nothing");
}

#[tokio::test]
async fn a_changed_body_for_an_applied_ordinal_is_refused_without_a_write() {
    let (_dir, db) = persistent_owner_db().await;
    let target = identity(&db).await;
    let applied = super::super::helpers::body("alpha-001", 1);
    run_apply(
        &db,
        apply_request(&target, empty_predecessor(), 0, submission(&applied)),
    )
    .await
    .expect("the original migration applies");

    // Same id and ordinal, a different body, and a SELF-CONSISTENT checksum:
    // only the durable applied prefix can expose the drift.
    let redefined = SchemaMigration::new("alpha-001", 1, "migration 1 redefined")
        .op(ddl::create_table("different_table").build())
        .expect("typed create-table operation is admitted")
        .build()
        .expect("test migration body is valid");

    let before = journal_rows(&db).await;
    let error = run_apply(
        &db,
        apply_request(&target, empty_predecessor(), 0, submission(&redefined)),
    )
    .await
    .expect_err("a redefined applied ordinal must be refused");
    assert_code(error, "schema_migration_checksum_mismatch");
    assert_eq!(
        journal_rows(&db).await,
        before,
        "the refusal writes nothing"
    );
}

#[tokio::test]
async fn a_failed_postcondition_leaves_started_and_intent_without_completion_and_is_reported() {
    let (_dir, db) = persistent_owner_db().await;
    let target = identity(&db).await;

    // The table already exists, so the create operation has a conflicting
    // pre-image; the handler's `if_not_exists` succeeds silently, and the
    // exact postcondition (created from absent) must fail. A fresh apply
    // refuses such a body, so the run is one already journaled and resumed.
    create_table(&db, "items_1").await;
    let migration = SchemaMigration::new("alpha-001", 1, "conflicting create")
        .op(ddl::create_table("items_1").if_not_exists().build())
        .expect("typed create-table operation is admitted")
        .build()
        .expect("test migration body is valid");
    db.system_store()
        .acquire_schema_migration_fence(
            target,
            0,
            migration.metadata.clone(),
            migration.clone(),
            checksum(&migration),
            false,
            &context(),
        )
        .await
        .unwrap();

    let error = run_apply(
        &db,
        apply_request(&target, empty_predecessor(), 1, submission(&migration)),
    )
    .await
    .expect_err("a conflicting create must fail its postcondition");
    assert_code(error, "schema_migration_postcondition_failed");

    // The journal is left resumable: started + intent for the operation,
    // an in-doubt marker with the postcondition evidence, and NO completion.
    let history = db
        .system_store()
        .read_schema_migration_history(target)
        .await
        .unwrap();
    let kinds: Vec<JournalEventKind> = history.events.iter().map(|e| e.kind).collect();
    assert_eq!(
        kinds,
        vec![
            JournalEventKind::Started,
            JournalEventKind::RecoveryAcquired,
            JournalEventKind::OperationIntent,
            JournalEventKind::InDoubt,
        ],
        "resumable journal: {kinds:?}"
    );
    assert!(!history
        .events
        .iter()
        .any(|event| event.kind == JournalEventKind::OperationComplete));
    assert!(history.applied.is_empty());
    assert!(
        history
            .events
            .last()
            .unwrap()
            .evidence
            .as_deref()
            .is_some_and(|evidence| evidence.contains("postcondition failed")),
        "the in-doubt evidence must name the failed postcondition"
    );
}

#[tokio::test]
async fn apply_creates_a_table_with_its_rules_and_a_later_operation_adds_one() {
    let (_dir, db) = persistent_owner_db().await;
    let target = identity(&db).await;
    let scope = field_scope(&db, "testdb", "main", &["name", "age"]).await;
    let resolver = scope.resolver.as_ref();
    let name = ddl::field(["name"])
        .string()
        .build(resolver)
        .expect("build rule");
    let age = ddl::add_schema_rule("people")
        .rule(ddl::field(["age"]).int())
        .build(resolver)
        .expect("build add rule");
    let migration = SchemaMigration::new("alpha-001", 1, "create with rules")
        .op(ddl::create_table("people").schema([name]).build())
        .expect("typed create-table operation is admitted")
        .op(age)
        .expect("typed add-rule operation is admitted")
        .build()
        .expect("test migration body is valid");

    let value = run_apply(
        &db,
        apply_request(
            &target,
            empty_predecessor(),
            0,
            submission_with_fields(&migration, "main", resolver, &["name", "age"]),
        ),
    )
    .await
    .expect("create with rules, then add one");
    assert_eq!(str_field(&value, "status"), "applied");

    let mut b = Batch::new();
    b.scopes([scope.scope.clone()]);
    b.try_insert(
        "ins",
        insert("people").row(doc().set("name", 1_i64).expect("row field")),
        resolver,
    )
    .expect("insert builds");
    db.execute("testdb", &b.try_build().unwrap())
        .await
        .expect_err("the rules given to create_table are in force");
}

#[tokio::test]
async fn rules_that_cannot_be_stored_are_refused_before_anything_is_journaled() {
    let (_dir, db) = persistent_owner_db().await;
    let target = identity(&db).await;
    let scope = field_scope(&db, "testdb", "main", &["name"]).await;
    let resolver = scope.resolver.as_ref();
    let rule = ddl::field(["name"])
        .type_tag("bogus_type")
        .build(resolver)
        .expect("build rule");
    let migration = SchemaMigration::new("alpha-001", 1, "unstorable rules")
        .op(ddl::create_table("people").schema([rule]).build())
        .expect("typed create-table operation is admitted")
        .build()
        .expect("test migration body is valid");

    let before = journal_rows(&db).await;
    let error = run_apply(
        &db,
        apply_request(
            &target,
            empty_predecessor(),
            0,
            submission_with_fields(&migration, "main", resolver, &["name"]),
        ),
    )
    .await
    .expect_err("an unknown type cannot be stored");
    assert_code(error, "bad_schema");
    assert_eq!(journal_rows(&db).await, before, "nothing is journaled");
    assert!(!db.get_db("testdb").unwrap().has_table("main", "people"));
}

/// The parent sits in its own repository, with its own dictionary.
#[tokio::test]
async fn a_migration_cannot_drop_or_rename_a_referenced_table() {
    let (_dir, db) = persistent_owner_db().await;
    let target = identity(&db).await;
    db.add_repo(
        "testdb",
        RepoConfig::new("app", BoxRepoFactory::in_memory()),
    )
    .await
    .unwrap();
    let meta = ResourceMeta {
        owner: OWNER,
        group: None,
        mode: 0o700,
    };
    db.set_resource_meta(&ResourcePath::store("testdb", "app"), &meta)
        .await
        .unwrap();

    let scope = field_scope(&db, "testdb", "app", &["dept_id"]).await;
    let resolver = scope.resolver.as_ref();
    let rule = ddl::field(["dept_id"])
        .int()
        .foreign_key("departments", "dept_id")
        .build(resolver)
        .expect("build rule");
    let mut b = Batch::new();
    b.scopes([scope.scope.clone()]);
    b.create_table("parent", ddl::create_table("departments").repo("app"));
    b.create_index(
        "ix",
        ddl::create_index("dept_id_idx", "departments")
            .repo("app")
            .field("dept_id")
            .build(resolver)
            .expect("build index"),
    );
    db.execute_as(OWNER, "testdb", &b.try_build().unwrap())
        .await
        .expect("indexed parent");
    let mut b = Batch::new();
    b.scopes([scope.scope.clone()]);
    b.create_table(
        "child",
        ddl::create_table("employees").repo("app").schema([rule]),
    );
    db.execute_as(OWNER, "testdb", &b.try_build().unwrap())
        .await
        .expect("referencing child");

    let drop_parent = SchemaMigration::new("alpha-001", 1, "drop the parent")
        .op(ddl::drop_table("departments")
            .repo("app")
            .hmac(String::new())
            .build()
            .expect("build drop"))
        .expect("typed drop-table operation is admitted")
        .build()
        .expect("test migration body is valid");
    let error = run_apply(
        &db,
        apply_request(&target, empty_predecessor(), 0, submission(&drop_parent)),
    )
    .await
    .expect_err("a migration cannot confirm a drop");
    assert_code(error, "hmac_required");
    let error = run_plan(
        &db,
        "testdb",
        empty_predecessor(),
        vec![submission(&drop_parent)],
        &target,
    )
    .await
    .expect_err("plan refuses what apply would");
    assert_code(error, "hmac_required");

    let rename_parent = SchemaMigration::new("alpha-001", 1, "rename the parent")
        .op(ddl::rename_table("departments", "units")
            .repo("app")
            .build())
        .expect("typed rename-table operation is admitted")
        .build()
        .expect("test migration body is valid");
    let error = run_apply(
        &db,
        apply_request(&target, empty_predecessor(), 0, submission(&rename_parent)),
    )
    .await
    .expect_err("a referenced table keeps its name");
    assert!(
        error.to_string().contains("referenced by a foreign key"),
        "got: {error}"
    );
    assert_code(error, "validation");
    let error = run_plan(
        &db,
        "testdb",
        empty_predecessor(),
        vec![submission(&rename_parent)],
        &target,
    )
    .await
    .expect_err("plan refuses what apply would");
    assert!(
        error.to_string().contains("referenced by a foreign key"),
        "got: {error}"
    );
    assert_code(error, "validation");
    assert!(journal_rows(&db).await.is_empty(), "nothing was journaled");
    assert!(db.schema_migration_gate_generation("testdb").is_none());
    let instance = db.get_db("testdb").unwrap();
    assert!(instance.has_table("app", "departments"));
    assert!(!instance.has_table("app", "units"));
}

/// What a DDL handler would refuse only during the run is refused by plan and
/// apply with the handler's code, and no journal row fences the database.
#[tokio::test]
async fn refusals_of_a_run_are_known_before_anything_is_journaled() {
    let (_dir, db) = persistent_owner_db().await;
    let target = identity(&db).await;
    let scope = field_scope(&db, "testdb", "main", &["a", "b"]).await;
    let resolver = scope.resolver.as_ref();
    let rule = ddl::field(["a"]).int().build(resolver).expect("build rule");
    let mut b = Batch::new();
    b.scopes([scope.scope.clone()]);
    b.create_table("items", ddl::create_table("items").schema([rule]));
    b.create_table("plain", ddl::create_table("plain"));
    b.create_table("taken", ddl::create_table("taken"));
    b.create_index(
        "ix",
        ddl::create_index("ix_a", "plain")
            .field("a")
            .build(resolver)
            .expect("build fixture index"),
    );
    db.execute_as(OWNER, "testdb", &b.try_build().unwrap())
        .await
        .expect("fixture tables");

    let one = |operation: BatchOp| {
        SchemaMigration::new("alpha-001", 1, "refused")
            .op(operation)
            .expect("typed operation is admitted")
            .build()
            .expect("test migration body is valid")
    };
    let nested = ddl::field(["a", "b"])
        .int()
        .default(1_i64)
        .build(resolver)
        .expect("build nested rule");
    let index = ddl::create_index("ix_plain", "plain")
        .field("a")
        .sorted()
        .unique()
        .build(resolver)
        .expect("build index");
    let rename_twice = SchemaMigration::new("alpha-001", 1, "refused")
        .op(ddl::create_table("fresh").build())
        .unwrap()
        .op(ddl::rename_table("fresh", "taken").build())
        .unwrap()
        .build()
        .unwrap();
    let cases = [
        (
            one(ddl::rename_table("items", "moved").build()),
            Some("validation"),
            "schema-bearing",
        ),
        (
            one(ddl::rename_table("plain", "taken").build()),
            Some("validation"),
            "already exists",
        ),
        (
            one(ddl::rename_table("ghost", "moved").build()),
            None,
            "not found",
        ),
        (
            one(ddl::create_table("plain").build()),
            Some("exists"),
            "already exists",
        ),
        (
            one(ddl::create_table("plain").if_not_exists().build()),
            Some("exists"),
            "Table 'plain' already exists",
        ),
        (
            one(ddl::create_index("ix_a", "plain")
                .field("a")
                .if_not_exists()
                .build(resolver)
                .expect("build index")),
            Some("exists"),
            "Index 'ix_a' already exists",
        ),
        (
            one(ddl::add_schema_rule("plain")
                .rule(nested)
                .build(resolver)
                .expect("build add rule")),
            Some("nested_path_transform_not_supported"),
            "",
        ),
        (
            one(ddl::set_table_schema("items").expected_version(99).build()),
            Some("version_conflict"),
            "99",
        ),
        (
            one(ddl::rename_index("plain", "missing", "other").build()),
            Some("rename_index_failed"),
            "not found",
        ),
        (
            one(ddl::rename_index("plain", "missing", "other")
                .if_exists()
                .build()),
            Some("rename_index_failed"),
            "not found",
        ),
        (one(index), None, "both sorted and unique"),
        (rename_twice, Some("validation"), "already exists"),
    ];
    for (migration, code, reason) in cases {
        let submitted = submission_with_fields(&migration, "main", resolver, &["a", "b"]);
        let plan = run_plan(
            &db,
            "testdb",
            empty_predecessor(),
            vec![submitted.clone()],
            &target,
        )
        .await
        .expect_err("plan refuses");
        let apply = run_apply(
            &db,
            apply_request(&target, empty_predecessor(), 0, submitted),
        )
        .await
        .expect_err("apply refuses");
        for error in [plan, apply] {
            assert_eq!(error.code(), code, "{error}");
            assert!(error.to_string().contains(reason), "{reason}: {error}");
        }
        assert!(journal_rows(&db).await.is_empty(), "{reason}: journaled");
        assert!(db.schema_migration_gate_generation("testdb").is_none());
    }
}

/// A migration is refused whole while a backup runs, fresh or resumed: nothing
/// is journaled and the database is not fenced.
#[tokio::test]
async fn a_migration_is_refused_whole_while_a_backup_runs() {
    let (_dir, db) = persistent_owner_db().await;
    let target = identity(&db).await;
    let scope = field_scope(&db, "testdb", "main", &["name"]).await;
    let resolver = scope.resolver.as_ref();
    let mut setup = Batch::new();
    setup.op("ct", ddl::create_table("items").build());
    db.execute_as(OWNER, "testdb", &setup.try_build().unwrap())
        .await
        .expect("fixture table");
    let body = |operation: BatchOp| {
        SchemaMigration::new("alpha-001", 1, "during a backup")
            .op(operation)
            .expect("typed operation is admitted")
            .build()
            .expect("test migration body is valid")
    };
    let rules = body(ddl::set_table_schema("items").build());
    let index = body(
        ddl::create_index("ix_name", "items")
            .field("name")
            .build(resolver)
            .expect("build index"),
    );
    let request = |migration: &SchemaMigrationBody| {
        let submitted = submission_with_fields(migration, "main", resolver, &["name"]);
        apply_request(&target, empty_predecessor(), 0, submitted)
    };
    let mut write = Batch::new();
    write.scopes([scope.scope.clone()]);
    write
        .try_insert(
            "ins",
            insert("items").row(doc().set("name", "kept").expect("literal field")),
            resolver,
        )
        .unwrap();

    let backup = db.hold_dropped_data().await;
    for migration in [&rules, &index] {
        let error = run_apply(&db, request(migration))
            .await
            .expect_err("no migration starts while a backup runs");
        assert_code(error, "tx_conflict");
    }
    assert!(journal_rows(&db).await.is_empty(), "nothing was journaled");
    assert!(db.schema_migration_gate_generation("testdb").is_none());
    db.execute_as(OWNER, "testdb", &write.try_build().unwrap())
        .await
        .expect("the database is not fenced");
    drop(backup);

    // An interrupted run is refused the same way and stays resumable.
    db.system_store()
        .acquire_schema_migration_fence(
            target,
            0,
            rules.metadata.clone(),
            rules.clone(),
            checksum(&rules),
            false,
            &context(),
        )
        .await
        .unwrap();
    let journaled = journal_rows(&db).await;
    let resume = || apply_request(&target, empty_predecessor(), 1, submission(&rules));
    let backup = db.hold_dropped_data().await;
    let error = run_apply(&db, resume())
        .await
        .expect_err("no resume while a backup runs");
    assert_code(error, "tx_conflict");
    assert_eq!(journal_rows(&db).await, journaled);
    drop(backup);
    let applied = run_apply(&db, resume())
        .await
        .expect("resumes once the backup ends");
    assert_eq!(str_field(&applied, "status"), "applied");
}

/// The end check looks for every effect where the later operations left it.
#[tokio::test]
async fn the_final_check_follows_later_renames_and_rewrites() {
    let (_dir, db) = persistent_owner_db().await;
    let target = identity(&db).await;
    let scope = field_scope(&db, "testdb", "main", &["name", "age"]).await;
    let resolver = scope.resolver.as_ref();
    let name = || ddl::field(["name"]).string().build(resolver).expect("rule");
    let operations = [
        ddl::create_table("a").build(),
        ddl::create_index("ix", "a")
            .field("name")
            .build(resolver)
            .expect("build index"),
        ddl::rename_index("a", "ix", "ix2").build(),
        ddl::rename_table("a", "b").build(),
        ddl::rename_table("b", "c").build(),
        ddl::create_table("a").build(),
        ddl::create_table("d").build(),
        ddl::set_table_schema("d").rules(vec![name()]).build(),
        ddl::add_schema_rule("d")
            .rule(ddl::field(["age"]).int())
            .build(resolver)
            .expect("build add rule"),
        ddl::remove_schema_rule("d", ["name"])
            .build(resolver)
            .expect("build remove rule"),
        ddl::create_table("e").build(),
        ddl::remove_schema_rule("e", ["name"])
            .build(resolver)
            .expect("build remove rule"),
        ddl::rename_table("e", "f").build(),
    ];
    let mut migration = SchemaMigration::new("alpha-001", 1, "later operations");
    for operation in operations {
        migration = migration.op(operation).expect("admitted operation");
    }
    let migration = migration.build().expect("test migration body is valid");
    let submitted = submission_with_fields(&migration, "main", resolver, &["name", "age"]);

    let applied = run_apply(
        &db,
        apply_request(&target, empty_predecessor(), 0, submitted),
    )
    .await
    .expect("every effect is where the body left it");
    assert_eq!(str_field(&applied, "status"), "applied");
    let instance = db.get_db("testdb").expect("database");
    for table in ["a", "c", "d", "f"] {
        assert!(instance.has_table("main", table), "{table}");
    }
    for table in ["b", "e"] {
        assert!(!instance.has_table("main", table), "{table}");
    }
    let renamed = instance.get_table("main", "c").await.expect("table");
    assert!(renamed.any_index_exists("ix2").await);
}

/// A resumed run follows them too: a completed create whose table the
/// interrupted rename had already moved.
#[tokio::test]
async fn a_resumed_run_follows_the_rename_it_was_interrupted_in() {
    let (_dir, db) = persistent_owner_db().await;
    let target = identity(&db).await;
    let migration = SchemaMigration::new("alpha-001", 1, "create and rename")
        .op(ddl::create_table("a").build())
        .expect("admitted operation")
        .op(ddl::rename_table("a", "b").build())
        .expect("admitted operation")
        .build()
        .expect("test migration body is valid");
    let store = db.system_store();
    let generation = store
        .acquire_schema_migration_fence(
            target,
            0,
            migration.metadata.clone(),
            migration.clone(),
            checksum(&migration),
            false,
            &context(),
        )
        .await
        .unwrap();
    // The journal and the effects of a run that stopped after the rename.
    let steps = [
        (
            JournalEventKind::OperationIntent,
            0,
            Some("pre_state=absent"),
        ),
        (JournalEventKind::OperationComplete, 0, Some("created")),
        (JournalEventKind::OperationIntent, 1, None),
    ];
    for (kind, index, evidence) in steps {
        let step = SchemaMigrationStep {
            kind,
            operation_index: Some(index),
            evidence: evidence.map(str::to_string),
        };
        store
            .append_schema_migration_event(
                target,
                generation,
                migration.metadata.clone(),
                checksum(&migration),
                step,
                &context(),
            )
            .await
            .unwrap();
    }
    create_table(&db, "a").await;
    let mut rename = Batch::new();
    rename.op("rn", ddl::rename_table("a", "b").build());
    db.execute("testdb", &rename.try_build().unwrap())
        .await
        .expect("rename");

    let applied = run_apply(
        &db,
        apply_request(&target, empty_predecessor(), 1, submission(&migration)),
    )
    .await
    .expect("resumes");
    assert_eq!(str_field(&applied, "status"), "applied");
}

/// A later step naming one rule leaves the rest of an earlier set to check: a
/// set journaled as done but not stored is still seen.
#[tokio::test]
async fn a_lost_rule_set_is_seen_despite_a_later_single_rule_change() {
    let (_dir, db) = persistent_owner_db().await;
    let target = identity(&db).await;
    create_table(&db, "people").await;
    let scope = field_scope(&db, "testdb", "main", &["name", "age"]).await;
    let resolver = scope.resolver.as_ref();
    let name = ddl::field(["name"]).string().build(resolver).expect("rule");
    let add = || {
        ddl::add_schema_rule("people")
            .rule(ddl::field(["age"]).int())
            .build(resolver)
            .expect("build add rule")
    };
    let migration = SchemaMigration::new("alpha-001", 1, "set, then add")
        .op(ddl::set_table_schema("people").rules(vec![name]).build())
        .unwrap()
        .op(add())
        .unwrap()
        .build()
        .unwrap();
    let submitted = submission_with_fields(&migration, "main", resolver, &["name", "age"]);
    let digest = submitted.checksum;
    let store = db.system_store();
    let generation = store
        .acquire_schema_migration_fence(
            target,
            0,
            migration.metadata.clone(),
            migration.clone(),
            digest,
            false,
            &context(),
        )
        .await
        .unwrap();
    let steps = [
        (JournalEventKind::OperationIntent, 0, None),
        (JournalEventKind::OperationComplete, 0, Some("set schema")),
        (JournalEventKind::OperationIntent, 1, None),
        (JournalEventKind::OperationComplete, 1, Some("added rule")),
    ];
    for (kind, index, evidence) in steps {
        let step = SchemaMigrationStep {
            kind,
            operation_index: Some(index),
            evidence: evidence.map(str::to_string),
        };
        store
            .append_schema_migration_event(
                target,
                generation,
                migration.metadata.clone(),
                digest,
                step,
                &context(),
            )
            .await
            .unwrap();
    }
    // Only the added rule is there: the set it came after was lost.
    let mut effect = Batch::new();
    effect.scopes([scope.scope.clone()]);
    effect.op("add", add());
    db.execute("testdb", &effect.try_build().unwrap())
        .await
        .expect("the later step's effect");

    let error = run_apply(
        &db,
        apply_request(&target, empty_predecessor(), generation, submitted),
    )
    .await
    .expect_err("the set is not stored");
    assert_code(error, "schema_migration_postcondition_failed");
}
