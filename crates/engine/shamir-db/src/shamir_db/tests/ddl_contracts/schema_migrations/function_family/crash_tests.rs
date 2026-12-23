//! Restart function-family migrations from real durable journal prefixes.

use base64::{engine::general_purpose::STANDARD, Engine};
use shamir_query_builder::ddl;
use shamir_query_types::admin::types::schema_migration::{SchemaMigrationBody, SchemaMigrationOp};
use shamir_query_types::batch::BatchOp;
use shamir_query_types::WriteOp;
use shamir_test_diag::FlakeGuard;

use super::super::helpers::{checksum, on_big_stack};
use super::helpers::{
    apply_request, body, bounded, create_function, create_validator, history, identity,
    init_waiting_for_locks, persistent_owner_db, run_apply, run_op, DB, OWNER, REPO,
};
use crate::shamir_db::execute::admin_db_schema_migration::{test_capture_intent, test_verify};
use crate::shamir_db::system_store::{
    FormatEpoch, JournalEventKind, SchemaMigrationContext, SchemaMigrationStep,
};
use crate::types::value::QueryValue;
use crate::ShamirDb;

const NEXT: &str = "next_function";
const SOURCE: &str = "old_function";
const DESTINATION: &str = "new_function";

#[derive(Clone, Copy, Debug)]
pub(super) enum CrashWindow {
    AfterIntent,
    AfterEffect,
    BetweenOperations,
}

/// Store the started event and operation 0 intent, optionally perform the
/// actual effect as OWNER, then optionally record completion. No live
/// runner or durability fault counters are involved.
pub(super) async fn journal_prefix(
    db: &ShamirDb,
    migration: &SchemaMigrationBody,
    effect: Option<BatchOp>,
    window: CrashWindow,
) {
    let operation = &migration.operations[0];
    let evidence = if matches!(operation, SchemaMigrationOp::BindValidator(_)) {
        // Bind is deferred at admission; this intent is deliberately synthetic.
        assert!(matches!(window, CrashWindow::AfterIntent));
        None
    } else {
        Some(
            bounded(
                "capture operation intent",
                test_capture_intent(db, DB, OWNER, operation),
            )
            .await
            .unwrap(),
        )
    };
    let target = bounded("read migration identity", identity(db)).await;
    let store = db.system_store();
    let context = SchemaMigrationContext::new(OWNER, FormatEpoch::Unknown);
    let metadata = migration.metadata.clone();
    let digest = checksum(migration);
    let generation = bounded(
        "acquire migration fence",
        store.acquire_schema_migration_fence(
            target,
            0,
            metadata.clone(),
            migration.clone(),
            checksum(migration),
            false,
            &context,
        ),
    )
    .await
    .unwrap();
    assert_eq!(generation, 1);
    bounded(
        "journal migration event",
        store.append_schema_migration_event(
            target,
            generation,
            metadata.clone(),
            digest,
            SchemaMigrationStep {
                kind: JournalEventKind::OperationIntent,
                operation_index: Some(0),
                evidence: evidence.clone(),
            },
            &context,
        ),
    )
    .await
    .unwrap();
    if !matches!(window, CrashWindow::AfterIntent) {
        bounded(
            "apply recorded operation",
            run_op(
                db,
                effect.expect("crash window requires a committed effect"),
            ),
        )
        .await
        .unwrap();
    }
    if matches!(window, CrashWindow::BetweenOperations) {
        let completion = bounded(
            "verify recorded operation",
            test_verify(db, DB, OWNER, operation, evidence.as_deref()),
        )
        .await
        .unwrap();
        bounded(
            "journal operation completion",
            store.append_schema_migration_event(
                target,
                generation,
                metadata,
                digest,
                SchemaMigrationStep {
                    kind: JournalEventKind::OperationComplete,
                    operation_index: Some(0),
                    evidence: Some(completion),
                },
                &context,
            ),
        )
        .await
        .unwrap();
    }
}

pub(super) async fn reopen(dir: &tempfile::TempDir, db: ShamirDb) -> ShamirDb {
    bounded("flush before reopen", db.flush_all_for_test())
        .await
        .unwrap();
    drop(db);
    let db = init_waiting_for_locks(dir.path().join("system")).await;
    assert_eq!(db.schema_migration_gate_in_doubt_generation(DB), Some(1));
    db
}

async fn function_row(db: &ShamirDb, name: &str) -> Option<QueryValue> {
    bounded("load function row", db.system_store().load_function(name))
        .await
        .unwrap()
}

async fn validator_row(db: &ShamirDb, name: &str) -> Option<QueryValue> {
    bounded("load validator row", db.system_store().load_validator(name))
        .await
        .unwrap()
}

async fn assert_resumed(db: &ShamirDb, migration: &SchemaMigrationBody) {
    let target = bounded("read resumed migration identity", identity(db)).await;
    let prior = bounded("read pre-resume journal", history(db, target)).await;
    assert!(prior
        .events
        .iter()
        .all(|event| event.operation_index != Some(1)));
    assert!(
        bounded("check next function absent", function_row(db, NEXT))
            .await
            .is_none()
    );
    let value = bounded(
        "resume migration",
        run_apply(db, apply_request(target, None, 1, migration)),
    )
    .await
    .unwrap();
    assert_eq!(value["status"].as_str(), Some("applied"));
    assert!(
        bounded("check next function present", function_row(db, NEXT))
            .await
            .is_some()
    );
    let after = bounded("read post-resume journal", history(db, target)).await;
    assert!(after.events.starts_with(&prior.events));
    assert_eq!(after.applied.len(), 1);
    assert!(!after.in_doubt);
    for kind in [
        JournalEventKind::OperationIntent,
        JournalEventKind::OperationComplete,
    ] {
        let indices: Vec<_> = after
            .events
            .iter()
            .filter(|event| event.kind == kind)
            .map(|event| event.operation_index)
            .collect();
        assert_eq!(indices, [Some(0), Some(1)]);
    }
    assert!(db.schema_migration_gate_in_doubt_generation(DB).is_none());
}

async fn function_create_resume(window: CrashWindow, test_name: &'static str) {
    let guard = FlakeGuard::new(test_name);
    let (dir, db) = persistent_owner_db().await;
    guard.mark("owner db ready");
    let create = create_function("created_function");
    let migration = body(
        "create-function-crash",
        1,
        [create.clone(), create_function(NEXT)],
    );
    journal_prefix(&db, &migration, Some(create), window).await;
    guard.mark("prefix journaled");
    let db = reopen(&dir, db).await;
    guard.mark("reopened");
    let before = function_row(&db, "created_function").await;
    assert_eq!(before.is_none(), matches!(window, CrashWindow::AfterIntent));
    assert_resumed(&db, &migration).await;
    guard.mark("resumed");
    let after = function_row(&db, "created_function").await.unwrap();
    assert_eq!(
        after["wasm_b64"].as_str(),
        Some(super::helpers::wasm().as_str())
    );
    if let Some(before) = before {
        assert_eq!(
            before, after,
            "must keep the proven registration: {window:?}"
        );
    }
}

async fn validator_create_resume(window: CrashWindow, test_name: &'static str) {
    let guard = FlakeGuard::new(test_name);
    let (dir, db) = persistent_owner_db().await;
    guard.mark("owner db ready");
    let create = create_validator("created_validator");
    let migration = body(
        "create-validator-crash",
        1,
        [create.clone(), create_function(NEXT)],
    );
    journal_prefix(&db, &migration, Some(create), window).await;
    guard.mark("prefix journaled");
    let db = reopen(&dir, db).await;
    guard.mark("reopened");
    let before = validator_row(&db, "created_validator").await;
    assert_eq!(before.is_none(), matches!(window, CrashWindow::AfterIntent));
    assert_resumed(&db, &migration).await;
    guard.mark("resumed");
    let after = validator_row(&db, "created_validator").await.unwrap();
    assert_eq!(
        after["wasm_b64"].as_str(),
        Some(super::helpers::wasm().as_str())
    );
    assert!(db.validators().id_for_name("created_validator").is_some());
    if let Some(before) = before {
        assert_eq!(
            before, after,
            "must keep the proven validator ID: {window:?}"
        );
    }
}

async fn function_rename_resume(window: CrashWindow, test_name: &'static str) {
    let guard = FlakeGuard::new(test_name);
    let (dir, db) = persistent_owner_db().await;
    guard.mark("owner db ready");
    run_op(&db, create_function(SOURCE)).await.unwrap();
    let original = function_row(&db, SOURCE).await.unwrap();
    let rename = ddl::rename_function(SOURCE, DESTINATION);
    let migration = body(
        "rename-function-crash",
        1,
        [rename.clone(), create_function(NEXT)],
    );
    journal_prefix(&db, &migration, Some(rename), window).await;
    guard.mark("prefix journaled");
    let db = reopen(&dir, db).await;
    guard.mark("reopened");
    let before = function_row(&db, DESTINATION).await;
    assert_eq!(before.is_none(), matches!(window, CrashWindow::AfterIntent));
    assert_resumed(&db, &migration).await;
    guard.mark("resumed");
    assert!(function_row(&db, SOURCE).await.is_none());
    let after = function_row(&db, DESTINATION).await.unwrap();
    assert_eq!(after.get("wasm_b64"), original.get("wasm_b64"));
    if let Some(before) = before {
        assert_eq!(before, after, "must not replay a proven rename: {window:?}");
    }
}

#[test]
fn function_create_resumes_after_intent() {
    on_big_stack(|| {
        function_create_resume(CrashWindow::AfterIntent, "function_create_after_intent")
    });
}

#[test]
fn function_create_resumes_after_effect() {
    on_big_stack(|| {
        function_create_resume(CrashWindow::AfterEffect, "function_create_after_effect")
    });
}

#[test]
fn function_create_resumes_between_operations() {
    on_big_stack(|| {
        function_create_resume(
            CrashWindow::BetweenOperations,
            "function_create_between_operations",
        )
    });
}

#[test]
fn validator_create_resumes_after_intent() {
    on_big_stack(|| {
        validator_create_resume(CrashWindow::AfterIntent, "validator_create_after_intent")
    });
}

#[test]
fn validator_create_resumes_after_effect() {
    on_big_stack(|| {
        validator_create_resume(CrashWindow::AfterEffect, "validator_create_after_effect")
    });
}

#[test]
fn validator_create_resumes_between_operations() {
    on_big_stack(|| {
        validator_create_resume(
            CrashWindow::BetweenOperations,
            "validator_create_between_operations",
        )
    });
}

#[test]
fn function_rename_resumes_after_intent() {
    on_big_stack(|| {
        function_rename_resume(CrashWindow::AfterIntent, "function_rename_after_intent")
    });
}

#[test]
fn function_rename_resumes_after_effect() {
    on_big_stack(|| {
        function_rename_resume(CrashWindow::AfterEffect, "function_rename_after_effect")
    });
}

#[test]
fn function_rename_resumes_between_operations() {
    on_big_stack(|| {
        function_rename_resume(
            CrashWindow::BetweenOperations,
            "function_rename_between_operations",
        )
    });
}

#[test]
fn completed_function_with_replaced_code_refuses_resume_without_replay() {
    on_big_stack(|| async {
        let (dir, db) = persistent_owner_db().await;
        let create = create_function("drifted_function");
        let migration = body(
            "function-code-drift",
            1,
            [create.clone(), create_function(NEXT)],
        );
        journal_prefix(
            &db,
            &migration,
            Some(create),
            CrashWindow::BetweenOperations,
        )
        .await;

        let changed = STANDARD.encode(
            wat::parse_str(
                r#"(module
        (memory (export "memory") 2)
        (func (export "shamir_alloc") (param i32) (result i32) i32.const 2048)
        (func (export "shamir_call") (param i32 i32) (result i64) i64.const 0)
    )"#,
            )
            .unwrap(),
        );
        // The embedded executor consumes the ordinary admin operation; the
        // server's transport HMAC verification is outside this fixture.
        let replacement = ddl::create_function("drifted_function")
            .wasm(changed.as_str())
            .replace()
            .hmac("00".repeat(32))
            .build()
            .unwrap();
        run_op(&db, replacement).await.unwrap();
        let db = reopen(&dir, db).await;
        let drifted = bounded(
            "read drifted function row",
            function_row(&db, "drifted_function"),
        )
        .await
        .unwrap();
        assert_eq!(drifted["wasm_b64"].as_str(), Some(changed.as_str()));
        let target = identity(&db).await;
        let prior = history(&db, target).await;
        let error = bounded(
            "reject migration after code drift",
            run_apply(&db, apply_request(target, None, 1, &migration)),
        )
        .await
        .expect_err("completion must not hide changed code");
        assert_eq!(
            error.code(),
            Some("schema_migration_postcondition_failed"),
            "{error}"
        );
        assert!(error.to_string().contains("durably completed"), "{error}");
        assert_eq!(
            bounded(
                "function row after drift refusal",
                function_row(&db, "drifted_function"),
            )
            .await,
            Some(drifted)
        );
        assert!(
            bounded("confirm next function absent", function_row(&db, NEXT))
                .await
                .is_none()
        );
        let after = history(&db, target).await;
        assert!(after.events.starts_with(&prior.events));
        let added: Vec<_> = after.events[prior.events.len()..]
            .iter()
            .map(|event| event.kind)
            .collect();
        assert_eq!(added, [JournalEventKind::RecoveryAcquired]);
    });
}

#[test]
fn ambiguous_pending_function_rename_stays_in_doubt_without_next_effect() {
    on_big_stack(|| async {
        let (dir, db) = persistent_owner_db().await;
        run_op(&db, create_function(SOURCE)).await.unwrap();
        let migration = body(
            "ambiguous-rename",
            1,
            [
                ddl::rename_function(SOURCE, DESTINATION),
                create_function(NEXT),
            ],
        );
        journal_prefix(&db, &migration, None, CrashWindow::AfterIntent).await;
        // Both names carry matching code, but the source still exists, so the
        // intended rename cannot be proven and must not be retried.
        run_op(&db, create_function(DESTINATION)).await.unwrap();
        let db = reopen(&dir, db).await;
        let source = bounded("load pending rename source", function_row(&db, SOURCE))
            .await
            .unwrap();
        let destination = bounded(
            "load conflicting rename destination",
            function_row(&db, DESTINATION),
        )
        .await
        .unwrap();
        let target = identity(&db).await;
        for generation in [1, 2] {
            let error = run_apply(&db, apply_request(target, None, generation, &migration))
                .await
                .expect_err("ambiguous rename cannot advance");
            assert_eq!(error.code(), Some("schema_migration_in_doubt"), "{error}");
            assert_eq!(
                db.schema_migration_gate_in_doubt_generation(DB),
                Some(generation + 1)
            );
            assert_eq!(
                bounded(
                    "confirm source registration unchanged",
                    function_row(&db, SOURCE),
                )
                .await
                .as_ref(),
                Some(&source)
            );
            assert_eq!(
                bounded(
                    "confirm destination function unchanged",
                    function_row(&db, DESTINATION),
                )
                .await
                .as_ref(),
                Some(&destination)
            );
            assert!(
                bounded("confirm target function absent", function_row(&db, NEXT))
                    .await
                    .is_none()
            );
            let after = history(&db, target).await;
            assert!(after.in_doubt);
            assert!(after.applied.is_empty());
            assert_eq!(after.current_status, Some(JournalEventKind::InDoubt));
            assert!(after
                .events
                .iter()
                .all(|event| event.operation_index != Some(1)
                    && event.kind != JournalEventKind::OperationComplete));
            assert_eq!(after.events.last().unwrap().operation_index, Some(0));
        }
    });
}

#[test]
fn synthetic_pending_bind_is_deferred_before_replay_and_next_effect() {
    on_big_stack(|| async {
        let (dir, db) = persistent_owner_db().await;
        bounded(
            "create table for deferred bind",
            run_op(&db, ddl::create_table("items").repo(REPO).build()),
        )
        .await
        .unwrap();
        bounded(
            "create validator for deferred bind",
            run_op(&db, create_validator("row_guard")),
        )
        .await
        .unwrap();
        let bind = ddl::bind_validator("row_guard", "items")
            .db(DB)
            .repo(REPO)
            .ops([WriteOp::Insert])
            .build();
        let migration = body("pending-bind", 1, [bind, create_function(NEXT)]);
        journal_prefix(&db, &migration, None, CrashWindow::AfterIntent).await;
        let db = reopen(&dir, db).await;
        let target = identity(&db).await;
        let prior = history(&db, target).await;
        let error = run_apply(&db, apply_request(target, None, 1, &migration))
            .await
            .expect_err("even a journaled bind is deferred");
        assert!(
            error
                .to_string()
                .contains("schema_migration_operation_deferred:"),
            "{error}"
        );
        assert_eq!(
            bounded(
                "confirm journal unchanged after deferred bind",
                history(&db, target)
            )
            .await,
            prior
        );
        assert_eq!(db.schema_migration_gate_in_doubt_generation(DB), Some(1));
        bounded(
            "verify seed catalogue after deferred bind",
            db.check_seed_catalogue(),
        )
        .await
        .unwrap();
        assert!(bounded(
            "verify no validator binding",
            db.list_validator_bindings(DB, REPO, "items")
        )
        .await
        .unwrap()
        .is_empty());
        assert!(
            bounded("confirm next function absent", function_row(&db, NEXT),)
                .await
                .is_none()
        );
    });
}
