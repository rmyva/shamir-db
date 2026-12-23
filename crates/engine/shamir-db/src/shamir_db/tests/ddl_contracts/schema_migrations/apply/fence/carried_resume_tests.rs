//! A corrected run stopped while it records what the refused run had done:
//! the resume never executes a carried operation again, and judges it with
//! the carried operations after it.

use std::rc::Rc;

use base64::{engine::general_purpose::STANDARD, Engine};
use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl;
use shamir_query_builder::dict::FieldResolver;
use shamir_query_builder::write::{doc, insert};
use shamir_query_builder::SchemaMigration;
use shamir_query_types::admin::types::schema_migration::{
    SchemaMigrationApplyRequest, SchemaMigrationBody, SchemaMigrationSubmission,
};
use shamir_query_types::batch::BatchOp;
use shamir_types::access::{ResourceMeta, ResourcePath};

use super::super::helpers::{context, on_big_stack};
use super::helpers::{
    apply_request, assert_code, empty_predecessor, identity, journal_rows, persistent_owner_db,
    run_apply, str_field, submission_with_fields, OWNER,
};
use crate::shamir_db::dict_scope::field_scope;
use crate::shamir_db::execute::admin_db_schema_migration::CARRY_READ_FAULT;
use crate::shamir_db::system_store::{DatabaseIdentity, JournalEventKind, SchemaMigrationStep};
use crate::ShamirDb;

/// Journal appends of the corrected run made before the stop: the fence is
/// append 1, the carried operation `n` spends appends `2n + 2` and `2n + 3`.
const BEFORE_FIRST_COMPLETION: usize = 2;
const BETWEEN_CARRIED_OPERATIONS: usize = 3;

struct Refused {
    _dir: tempfile::TempDir,
    db: ShamirDb,
    target: DatabaseIdentity,
    corrected: SchemaMigrationBody,
    submitted: SchemaMigrationSubmission,
}

fn body(operations: Vec<BatchOp>) -> SchemaMigrationBody {
    let mut migration = SchemaMigration::new("alpha-001", 1, "carried");
    for operation in operations {
        migration = migration.op(operation).expect("admitted operation");
    }
    migration.build().expect("test migration body is valid")
}

async fn run(db: &ShamirDb, operation: BatchOp) {
    let mut batch = Batch::new();
    batch.op("op", operation);
    db.execute_as(OWNER, "testdb", &batch.try_build().unwrap())
        .await
        .expect("fixture operation");
}

/// Table `people` with two rows of one name, so a unique index is refused.
async fn duplicates(db: &ShamirDb, resolver: &dyn FieldResolver) {
    let scope = field_scope(db, "testdb", "main", &["name"]).await;
    run(db, ddl::create_table("people").build()).await;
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

/// Apply `first` and `second` followed by a refused step, and prepare the
/// corrected body that keeps both.
async fn refused(
    tables: &[&str],
    operations: impl FnOnce(&dyn FieldResolver) -> [BatchOp; 2],
) -> Refused {
    let (dir, db) = persistent_owner_db().await;
    for path in [ResourcePath::FunctionNamespace, ResourcePath::WasmCompiler] {
        let meta = ResourceMeta {
            owner: OWNER,
            group: None,
            mode: 0o700,
        };
        db.set_resource_meta(&path, &meta).await.unwrap();
    }
    let target = identity(&db).await;
    let scope = field_scope(&db, "testdb", "main", &["name"]).await;
    let resolver = Rc::clone(&scope.resolver);
    duplicates(&db, resolver.as_ref()).await;
    for table in tables {
        run(&db, ddl::create_table(*table).build()).await;
    }
    let [first, second] = operations(resolver.as_ref());
    let unique = ddl::create_index("by_name", "people")
        .field("name")
        .unique()
        .build(resolver.as_ref())
        .expect("index");
    let failing = body(vec![first.clone(), second.clone(), unique]);
    let corrected = body(vec![first, second, ddl::create_table("done").build()]);
    let submit = |body: &SchemaMigrationBody| {
        submission_with_fields(body, "main", resolver.as_ref(), &["name"])
    };

    let error = run_apply(
        &db,
        apply_request(&target, empty_predecessor(), 0, submit(&failing)),
    )
    .await
    .expect_err("a unique index over duplicates is refused");
    assert_code(error, "validation");

    let submitted = submit(&corrected);
    Refused {
        _dir: dir,
        db,
        target,
        corrected,
        submitted,
    }
}

impl Refused {
    fn request(&self) -> SchemaMigrationApplyRequest {
        apply_request(&self.target, empty_predecessor(), 2, self.submitted.clone())
    }

    /// Run the corrected body, fail the journal append after `appends`, and
    /// resume it.
    async fn stop_and_resume(&self, appends: usize) {
        self.db
            .system_store()
            .arm_durability_tail_faults_after(2 * appends, 1);
        let error = run_apply(&self.db, self.request())
            .await
            .expect_err("the failed append stops the run");
        assert_code(error, "schema_migration_in_doubt");
        self.resume().await;
    }

    async fn resume(&self) {
        let applied = run_apply(&self.db, self.request())
            .await
            .expect("the resume finishes the carry over");
        assert_eq!(str_field(&applied, "status"), "applied");
        assert!(!self.db.schema_migration_in_doubt("testdb"));
        assert!(self.has_table("done"));
    }

    /// What the runner records when the check of its first carried operation
    /// fails. Returns the released fence generation.
    async fn refuse_at_first_carry_check(&self) -> u64 {
        let store = self.db.system_store();
        let metadata = self.corrected.metadata.clone();
        let checksum = self.submitted.checksum;
        let generation = store
            .acquire_schema_migration_fence(
                self.target,
                2,
                metadata.clone(),
                self.corrected.clone(),
                checksum,
                false,
                &context(),
            )
            .await
            .unwrap();
        store
            .refuse_schema_migration_step(
                (self.target, generation),
                metadata,
                checksum,
                (0, "operation 0 was refused and changed nothing".to_string()),
                &context(),
            )
            .await
            .unwrap()
    }

    fn has_table(&self, table: &str) -> bool {
        self.db.get_db("testdb").unwrap().has_table("main", table)
    }
}

fn renamed_twice(_: &dyn FieldResolver) -> [BatchOp; 2] {
    [
        ddl::rename_table("a", "b").build(),
        ddl::rename_table("b", "c").build(),
    ]
}

#[tokio::test]
async fn a_carried_rename_chain_resumes_from_a_stop_inside_an_operation() {
    let run = refused(&["a"], renamed_twice).await;

    run.stop_and_resume(BEFORE_FIRST_COMPLETION).await;

    assert!(!run.has_table("a") && !run.has_table("b") && run.has_table("c"));
    let history = run
        .db
        .system_store()
        .read_schema_migration_history(run.target)
        .await
        .unwrap();
    let announced: Vec<&str> = history
        .current_run()
        .iter()
        .filter(|event| event.kind == JournalEventKind::OperationIntent)
        .take(2)
        .filter_map(|event| event.evidence.as_deref())
        .collect();
    assert_eq!(announced, ["carried=2", "carried=2"]);
}

#[tokio::test]
async fn a_carried_rename_chain_resumes_from_a_stop_between_operations() {
    let run = refused(&["a"], renamed_twice).await;

    run.stop_and_resume(BETWEEN_CARRIED_OPERATIONS).await;

    assert!(!run.has_table("a") && !run.has_table("b") && run.has_table("c"));
}

#[tokio::test]
async fn a_carried_create_is_not_executed_again() {
    let run = refused(&[], |_| {
        [
            ddl::create_table("t").build(),
            ddl::rename_table("t", "u").build(),
        ]
    })
    .await;

    run.stop_and_resume(BEFORE_FIRST_COMPLETION).await;

    assert!(!run.has_table("t") && run.has_table("u"));
}

#[tokio::test]
async fn a_carried_index_is_not_created_again() {
    let run = refused(&[], |resolver| {
        let index = ddl::create_index("ix", "people")
            .field("name")
            .build(resolver)
            .expect("index");
        [index, ddl::rename_index("people", "ix", "jx").build()]
    })
    .await;

    run.stop_and_resume(BEFORE_FIRST_COMPLETION).await;

    let instance = run.db.get_db("testdb").unwrap();
    let people = instance.get_table("main", "people").await.unwrap();
    assert!(!people.index_exists("ix").await && people.index_exists("jx").await);
}

#[test]
fn a_carried_function_is_not_created_again() {
    on_big_stack(|| async {
        let run = refused(&[], |_| {
            // The minimal uploaded-module ABI of the function-family fixtures.
            let wasm = wat::parse_str(
                r#"(module
                    (memory (export "memory") 2)
                    (func (export "shamir_alloc") (param i32) (result i32) i32.const 1024)
                    (func (export "shamir_call") (param i32 i32) (result i64) i64.const 0))"#,
            )
            .unwrap();
            [
                ddl::create_function("f")
                    .wasm(STANDARD.encode(wasm))
                    .build()
                    .unwrap(),
                ddl::rename_function("f", "g"),
            ]
        })
        .await;

        run.stop_and_resume(BEFORE_FIRST_COMPLETION).await;

        let store = run.db.system_store();
        assert!(store.load_function("f").await.unwrap().is_none());
        assert!(store.load_function("g").await.unwrap().is_some());
    });
}

/// An earlier server journaled the carried intent without saying so, judged
/// the operation alone and left the run in doubt.
#[tokio::test]
async fn a_run_an_earlier_server_left_in_doubt_resumes() {
    let run = refused(&["a"], renamed_twice).await;
    let store = run.db.system_store();
    let metadata = run.corrected.metadata.clone();
    let checksum = run.submitted.checksum;
    let generation = store
        .acquire_schema_migration_fence(
            run.target,
            2,
            metadata.clone(),
            run.corrected.clone(),
            checksum,
            false,
            &context(),
        )
        .await
        .unwrap();
    for (kind, evidence) in [
        (JournalEventKind::OperationIntent, None),
        (
            JournalEventKind::InDoubt,
            Some("operation 0 is unresolved".to_string()),
        ),
    ] {
        store
            .append_schema_migration_event(
                run.target,
                generation,
                metadata.clone(),
                checksum,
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

    run.resume().await;

    assert!(!run.has_table("a") && !run.has_table("b") && run.has_table("c"));
}

fn created_twice(_: &dyn FieldResolver) -> [BatchOp; 2] {
    [
        ddl::create_table("first").build(),
        ddl::create_table("second").build(),
    ]
}

/// A run refused at a carried check does not forget what comes after it.
#[tokio::test]
async fn a_refusal_at_a_carry_check_keeps_what_the_earlier_run_did() {
    let run = refused(&["a"], renamed_twice).await;
    let generation = run.refuse_at_first_carry_check().await;
    let request = apply_request(
        &run.target,
        empty_predecessor(),
        generation,
        run.submitted.clone(),
    );

    run_apply(&run.db, request)
        .await
        .expect("both renames are carried");

    assert!(!run.has_table("a") && !run.has_table("b") && run.has_table("c"));
    assert!(run.has_table("done"));
}

#[tokio::test]
async fn an_operation_that_is_gone_is_not_remembered_as_done() {
    let test = refused(&[], created_twice).await;
    let generation = test.refuse_at_first_carry_check().await;
    run(&test.db, ddl::rename_table("second", "moved").build()).await;
    let request = apply_request(
        &test.target,
        empty_predecessor(),
        generation,
        test.submitted.clone(),
    );

    run_apply(&test.db, request)
        .await
        .expect("the missing table is created again");

    assert!(test.has_table("first") && test.has_table("second"));
}

#[tokio::test]
async fn a_read_error_while_checking_carried_operations_executes_nothing() {
    let run = refused(&[], |_| {
        [
            ddl::create_table("t").build(),
            ddl::rename_table("t", "u").build(),
        ]
    })
    .await;
    let journaled = journal_rows(&run.db).await;

    let error = CARRY_READ_FAULT
        .scope((), run_apply(&run.db, run.request()))
        .await
        .expect_err("a check that cannot read decides nothing");

    assert_code(error, "schema_migration_durability_unavailable");
    assert_eq!(journal_rows(&run.db).await, journaled);
    assert!(!run.has_table("t") && run.has_table("u") && !run.has_table("done"));
}
