use shamir_query_builder::{batch::Batch, ddl, write, SchemaMigration};
use shamir_query_types::admin::types::schema_migration::SchemaMigrationFunctionDependencies;
use shamir_query_types::read::OpSlot;
use shamir_types::types::record_id::RecordId;

use super::super::super::helpers::checksum;
use super::super::crash_tests::{journal_prefix, reopen, CrashWindow};
use super::super::helpers::{
    apply_request, body, bounded, create_function, create_validator, history, identity,
    persistent_owner_db, run_apply, run_batch, run_op, run_plan, wasm, DB, OWNER, REPO,
};
use crate::query::batch::BatchError;
use crate::shamir_db::system_store::{
    FormatEpoch, JournalEventKind, SchemaMigrationContext, SchemaMigrationStep,
};
use crate::types::value::QueryValue;
use crate::ShamirDb;
use shamir_types::access::{Actor, ResourceMeta, ResourcePath};

use crate::shamir_db::dict_scope::field_scope;

fn message(error: &BatchError) -> &str {
    match error {
        BatchError::QueryError { message, .. } => message,
        other => panic!("expected a query refusal, got {other:?}"),
    }
}

#[tokio::test]
async fn invalid_create_and_explicit_check_share_plan_and_apply_preflight_without_effects() {
    let (_dir, db) = persistent_owner_db().await;
    let target = identity(&db).await;
    let pristine = history(&db, target).await;
    // Valid base64, invalid WASM; no external compiler/toolchain needed.
    let invalid = "AA==";
    let check = ddl::check_function().wasm(invalid).build().unwrap();
    let direct = run_op(&db, check.clone())
        .await
        .expect_err("invalid WASM must fail admission");
    for operation in [
        ddl::create_function("broken")
            .wasm(invalid)
            .build()
            .unwrap(),
        check,
    ] {
        // A valid effect first proves the later bad op is preflighted, not
        // discovered after execution already wrote intent/catalogue state.
        let migration = body(
            "invalid-code",
            1,
            [create_function("valid_first"), operation],
        );
        let plan = run_plan(&db, target, &migration)
            .await
            .expect_err("plan must preflight code");
        let apply = run_apply(&db, apply_request(target, None, 0, &migration))
            .await
            .expect_err("apply must preflight code");
        for error in [&plan, &apply] {
            assert_eq!(error.code(), direct.code());
            assert_eq!(message(error), message(&direct));
        }
        assert_eq!(history(&db, target).await, pristine);
        assert!(db.schema_migration_gate_generation(DB).is_none());
        for name in ["valid_first", "broken"] {
            assert!(bounded(
                "check registration absent after preflight refusal",
                db.system_store().load_function(name)
            )
            .await
            .unwrap()
            .is_none());
        }
    }
}

#[tokio::test]
async fn hmac_gated_drops_and_replacements_are_refused_before_intent() {
    let (_dir, db) = persistent_owner_db().await;
    let target = identity(&db).await;
    run_op(&db, create_function("greeter")).await.unwrap();
    run_op(&db, create_validator("row_guard")).await.unwrap();
    let function = bounded(
        "read pre-migration function row",
        db.system_store().load_function("greeter"),
    )
    .await
    .unwrap()
    .unwrap();
    let validator = bounded(
        "read validator before HMAC rejection",
        db.system_store().load_validator("row_guard"),
    )
    .await
    .unwrap()
    .unwrap();
    let pristine = history(&db, target).await;
    // Inner tags cannot authorize an operation covered by the outer migration.
    let tag = "00".repeat(32);
    for operation in [
        ddl::drop_function("greeter")
            .hmac(tag.as_str())
            .build()
            .unwrap(),
        ddl::drop_validator("row_guard")
            .hmac(tag.as_str())
            .build()
            .unwrap(),
        ddl::create_function("greeter")
            .wasm(wasm())
            .replace()
            .hmac(tag.as_str())
            .build()
            .unwrap(),
        ddl::create_validator("row_guard")
            .wasm(wasm())
            .replace()
            .hmac(tag.as_str())
            .build()
            .unwrap(),
    ] {
        let migration = body("needs-hmac", 1, [operation]);
        let error = run_apply(&db, apply_request(target, None, 0, &migration))
            .await
            .expect_err("migration cannot authorize HMAC-required operations");
        assert_eq!(error.code(), Some("hmac_required"), "{error}");
        assert_eq!(history(&db, target).await, pristine);
        assert!(db.schema_migration_gate_generation(DB).is_none());
        assert_eq!(
            bounded(
                "check function unchanged after HMAC refusal",
                db.system_store().load_function("greeter")
            )
            .await
            .unwrap()
            .as_ref(),
            Some(&function)
        );
        assert_eq!(
            bounded(
                "check validator unchanged after HMAC refusal",
                db.system_store().load_validator("row_guard")
            )
            .await
            .unwrap()
            .as_ref(),
            Some(&validator)
        );
    }
}

#[tokio::test]
async fn plan_shows_declared_dependents_and_apply_refuses_unresolved_endpoint() {
    let (_dir, db) = persistent_owner_db().await;
    let target = identity(&db).await;
    run_op(&db, create_function("greeter")).await.unwrap();
    let pristine = history(&db, target).await;
    let migration = SchemaMigration::new("dependency-review", 1, "review author dependencies")
        .dependencies(vec![SchemaMigrationFunctionDependencies {
            function: "greeter".into(),
            depends_on: vec!["missing_callee".into()],
        }])
        .op(ddl::alter_function("greeter", "never"))
        .unwrap()
        .build()
        .unwrap();
    let original = bounded(
        "read pre-migration function row",
        db.system_store().load_function("greeter"),
    )
    .await
    .unwrap()
    .unwrap();
    let plan = run_plan(&db, target, &migration).await.unwrap();
    let QueryValue::List(recovery_summary) = &plan["recovery_summary"] else {
        panic!(
            "expected numeric recovery summary codes, got {:?}",
            plan["recovery_summary"]
        )
    };
    assert!(
        recovery_summary.contains(&QueryValue::Int(3)),
        "unresolved dependencies code missing: {:?}",
        recovery_summary
    );
    assert!(
        recovery_summary.contains(&QueryValue::Int(4)),
        "review declared dependencies code missing: {:?}",
        recovery_summary
    );
    let QueryValue::List(operations) = &plan["operations"] else {
        panic!("expected planned operations")
    };
    assert_eq!(operations.len(), 1);
    assert_eq!(
        operations[0]["dependent_functions"],
        QueryValue::List(vec![QueryValue::Str("greeter".into())])
    );
    let error = run_apply(&db, apply_request(target, None, 0, &migration))
        .await
        .expect_err("unresolved dependency must block apply");
    assert_eq!(
        error.code(),
        Some("schema_migration_postcondition_failed"),
        "{error}"
    );
    assert!(
        message(&error).contains("'missing_callee' could not be resolved"),
        "{error}"
    );
    assert_eq!(history(&db, target).await, pristine);
    assert!(db.schema_migration_gate_generation(DB).is_none());
    assert_eq!(
        bounded(
            "verify pre-migration function row retained",
            db.system_store().load_function("greeter")
        )
        .await
        .unwrap(),
        Some(original)
    );
}

#[tokio::test]
async fn bind_on_a_populated_table_is_deferred_without_binding_or_history_changes() {
    let (_dir, db) = persistent_owner_db().await;
    let target = identity(&db).await;
    run_op(&db, ddl::create_table("items").repo(REPO).build())
        .await
        .unwrap();
    run_op(&db, create_validator("row_guard")).await.unwrap();
    bounded("check seed catalogue", db.check_seed_catalogue())
        .await
        .unwrap();
    // The seed row lowers through the repo's real dictionary scope (the
    // field-ID wire): touch `_id`/`amount`, carry the matching ScopeTable,
    // and build the insert through the resolver.
    let scope = field_scope(&db, DB, REPO, &["_id", "amount"]).await;
    let mut batch = Batch::new();
    batch.scopes([scope.scope.clone()]);
    batch
        .try_insert(
            "seed",
            write::Insert::with_repo(REPO, "items").row(
                write::doc()
                    .set("_id", RecordId::new().to_string())
                    .expect("typed doc field")
                    .set("amount", -1i64)
                    .expect("typed doc field"),
            ),
            scope.resolver.as_ref(),
        )
        .unwrap();
    let inserted = run_batch(&db, batch).await.unwrap();
    assert_eq!(inserted.results[&OpSlot(0)].records.len(), 1);
    assert!(bounded(
        "verify validator bindings remain absent",
        db.list_validator_bindings(DB, REPO, "items")
    )
    .await
    .unwrap()
    .is_empty());
    let pristine = history(&db, target).await;

    // The gate doesn't drain writes staged before it was acquired, so even
    // a table scan would not safely establish the new binding's invariant.
    let migration = body(
        "deferred-bind",
        1,
        [ddl::bind_validator("row_guard", "items")
            .db(DB)
            .repo(REPO)
            .ops([ddl::WriteOp::Insert])
            .build()],
    );
    let error = run_apply(&db, apply_request(target, None, 0, &migration))
        .await
        .expect_err("bind must not activate a validator under this fence");
    assert_eq!(
        error.code(),
        Some("schema_migration_operation_deferred"),
        "{error}"
    );
    assert!(
        message(&error).starts_with("schema_migration_operation_deferred: "),
        "{error}"
    );
    assert!(
        message(&error).contains("'row_guard' to table 'testdb.main.items'"),
        "{error}"
    );
    assert!(bounded(
        "verify validator bindings remain absent",
        db.list_validator_bindings(DB, REPO, "items")
    )
    .await
    .unwrap()
    .is_empty());
    assert_eq!(history(&db, target).await, pristine);
    assert!(db.schema_migration_gate_generation(DB).is_none());
}

const SUPERUSER: Actor = Actor::Admin(1);
const RUST_SOURCE: &str = "pub fn never_compiled() {}";

async fn apply_as_superuser(
    db: &ShamirDb,
    request: shamir_query_types::admin::types::schema_migration::SchemaMigrationApplyRequest,
) -> QueryValue {
    let mut batch = Batch::new();
    batch.op(
        "op",
        shamir_query_builder::apply_application_schema_migration(request),
    );
    let request = batch.try_build().unwrap();
    let response = bounded("apply as superuser", db.execute_as(SUPERUSER, DB, &request))
        .await
        .expect("a superuser applies code");
    super::super::super::helpers::reply_value(&response.results[&OpSlot(0)].records[0])
}

/// A network server: the database manager holds every ACL these operations
/// check, and is still refused; only compiling `shamir` source follows its ACL.
/// Rust source is refused before the host compiler is reached.
#[tokio::test]
async fn a_database_manager_cannot_run_function_operations_on_a_server() {
    let (_dir, db) = persistent_owner_db().await;
    run_op(&db, create_function("greeter")).await.unwrap();
    run_op(&db, create_validator("row_guard")).await.unwrap();
    db.require_admin_for_migration_functions();
    let target = identity(&db).await;
    let pristine = history(&db, target).await;
    let function = db.system_store().load_function("greeter").await.unwrap();
    let validator = db.system_store().load_validator("row_guard").await.unwrap();
    for operation in [
        create_function("denied_fn"),
        create_validator("denied_guard"),
        ddl::check_function().wasm(wasm()).build().unwrap(),
        ddl::check_function()
            .source("rust", RUST_SOURCE)
            .build()
            .unwrap(),
        ddl::create_function("denied_rust")
            .source("rust", RUST_SOURCE)
            .build()
            .unwrap(),
        ddl::create_validator("denied_rust_guard")
            .source("rust", RUST_SOURCE)
            .build()
            .unwrap(),
        ddl::rename_function("greeter", "renamed_fn"),
        ddl::alter_function("greeter", "never"),
        ddl::rename_validator("row_guard", "renamed_guard"),
        ddl::bind_validator("row_guard", "items")
            .db(DB)
            .repo(REPO)
            .ops([ddl::WriteOp::Insert])
            .build(),
        ddl::unbind_validator("row_guard", "items")
            .db(DB)
            .repo(REPO)
            .build(),
    ] {
        let migration = body("functions", 1, [operation]);
        let plan = run_plan(&db, target, &migration)
            .await
            .expect_err("plan must refuse");
        let apply = run_apply(&db, apply_request(target, None, 0, &migration))
            .await
            .expect_err("apply must refuse");
        for error in [plan, apply] {
            assert_eq!(error.code(), Some("permission_denied"), "{error}");
        }
        assert_eq!(history(&db, target).await, pristine);
        assert!(db.schema_migration_gate_generation(DB).is_none());
    }
    let store = db.system_store();
    assert_eq!(store.load_function("greeter").await.unwrap(), function);
    assert_eq!(store.load_validator("row_guard").await.unwrap(), validator);
    for name in ["denied_fn", "denied_rust", "renamed_fn"] {
        assert!(store.load_function(name).await.unwrap().is_none());
    }
    for name in ["denied_guard", "denied_rust_guard", "renamed_guard"] {
        assert!(store.load_validator(name).await.unwrap().is_none());
    }

    // The fixture's compiler right admits a source check; without it, refused.
    let source = body(
        "source",
        1,
        [ddl::check_function()
            .source("shamir", "@entry procedure five() -> i64 { return 5; }")
            .build()
            .unwrap()],
    );
    run_plan(&db, target, &source)
        .await
        .expect("the compiler right admits source");
    let closed = ResourceMeta {
        owner: Actor::System,
        group: None,
        mode: 0o700,
    };
    db.set_resource_meta(&ResourcePath::WasmCompiler, &closed)
        .await
        .unwrap();
    let plan = run_plan(&db, target, &source)
        .await
        .expect_err("plan must refuse");
    let apply = run_apply(&db, apply_request(target, None, 0, &source))
        .await
        .expect_err("apply must refuse");
    for error in [plan, apply] {
        assert_eq!(error.code(), Some("permission_denied"), "{error}");
    }
    assert_eq!(history(&db, target).await, pristine);
}

#[tokio::test]
async fn a_migration_without_function_operations_keeps_the_database_managers_rights() {
    let (_dir, db) = persistent_owner_db().await;
    db.require_admin_for_migration_functions();
    let target = identity(&db).await;
    let migration = body(
        "tables-only",
        1,
        [
            ddl::create_table("items").repo(REPO).build(),
            ddl::create_table("audit").repo(REPO).build(),
        ],
    );
    run_plan(&db, target, &migration).await.expect("plan");
    let applied = run_apply(&db, apply_request(target, None, 0, &migration))
        .await
        .expect("apply");
    assert_eq!(applied["status"].as_str(), Some("applied"));
}

#[tokio::test]
async fn retrying_an_applied_code_migration_needs_a_superuser() {
    let (_dir, db) = persistent_owner_db().await;
    db.require_admin_for_migration_functions();
    let target = identity(&db).await;
    let migration = body("installed", 1, [create_function("installed_fn")]);
    let request = apply_request(target, None, 0, &migration);
    apply_as_superuser(&db, request.clone()).await;
    let applied = history(&db, target).await;

    let error = run_apply(&db, request).await.expect_err("retry");
    assert_eq!(error.code(), Some("permission_denied"), "{error}");
    assert_eq!(history(&db, target).await, applied);
}

#[tokio::test]
async fn resuming_an_interrupted_code_migration_needs_a_superuser() {
    let (dir, db) = persistent_owner_db().await;
    let migration = body("interrupted", 1, [create_function("resumed_fn")]);
    journal_prefix(&db, &migration, None, CrashWindow::AfterIntent).await;
    let db = reopen(&dir, db).await;
    db.require_admin_for_migration_functions();
    let target = identity(&db).await;
    let unresolved = history(&db, target).await;
    let request = apply_request(target, None, 1, &migration);

    let error = run_apply(&db, request.clone()).await.expect_err("resume");
    assert_eq!(error.code(), Some("permission_denied"), "{error}");
    assert_eq!(history(&db, target).await, unresolved);
    assert!(db
        .system_store()
        .load_function("resumed_fn")
        .await
        .unwrap()
        .is_none());

    let applied = apply_as_superuser(&db, request).await;
    assert_eq!(applied["status"].as_str(), Some("applied"));
}

/// Data `Write` on a table is not the right to drop its rules: resume needs
/// `Manage` on it, as a fresh apply does.
#[tokio::test]
async fn resuming_a_schema_rule_migration_needs_manage_on_the_table() {
    let (dir, db) = persistent_owner_db().await;
    run_op(&db, ddl::create_table("items").repo(REPO).build())
        .await
        .unwrap();
    let table = ResourcePath::table(DB, REPO, "items");
    let mut meta = ResourceMeta {
        owner: Actor::User(99),
        group: None,
        mode: 0o777,
    };
    db.set_resource_meta(&table, &meta).await.unwrap();
    let migration = body(
        "clear-rules",
        1,
        [ddl::set_table_schema("items").repo(REPO).build()],
    );
    let target = identity(&db).await;
    let context = SchemaMigrationContext::new(OWNER, FormatEpoch::Unknown);
    let generation = bounded(
        "acquire migration fence",
        db.system_store().acquire_schema_migration_fence(
            target,
            0,
            migration.metadata.clone(),
            migration.clone(),
            checksum(&migration),
            false,
            &context,
        ),
    )
    .await
    .unwrap();
    bounded(
        "journal operation intent",
        db.system_store().append_schema_migration_event(
            target,
            generation,
            migration.metadata.clone(),
            checksum(&migration),
            SchemaMigrationStep {
                kind: JournalEventKind::OperationIntent,
                operation_index: Some(0),
                evidence: None,
            },
            &context,
        ),
    )
    .await
    .unwrap();
    let db = reopen(&dir, db).await;
    let unresolved = history(&db, target).await;
    let request = apply_request(target, None, generation, &migration);

    let error = run_apply(&db, request.clone()).await.expect_err("resume");
    assert_eq!(error.code(), Some("access_denied"), "{error}");
    assert_eq!(history(&db, target).await, unresolved);

    meta.owner = OWNER;
    db.set_resource_meta(&table, &meta).await.unwrap();
    let applied = run_apply(&db, request)
        .await
        .expect("the table owner resumes");
    assert_eq!(applied["status"].as_str(), Some("applied"));
}

/// A taken name is known before anything runs, for a create and for a rename.
#[tokio::test]
async fn taken_function_and_validator_names_are_refused_before_intent() {
    let (_dir, db) = persistent_owner_db().await;
    let target = identity(&db).await;
    for name in ["greeter", "other"] {
        run_op(&db, create_function(name)).await.unwrap();
    }
    for name in ["row_guard", "spare_guard"] {
        run_op(&db, create_validator(name)).await.unwrap();
    }
    let pristine = history(&db, target).await;
    for operations in [
        vec![create_function("greeter")],
        vec![create_validator("row_guard")],
        vec![ddl::rename_function("other", "greeter")],
        vec![ddl::rename_validator("spare_guard", "row_guard")],
        vec![create_function("twice"), create_function("twice")],
    ] {
        let migration = body("taken", 1, operations);
        let plan = run_plan(&db, target, &migration)
            .await
            .expect_err("plan must refuse");
        let apply = run_apply(&db, apply_request(target, None, 0, &migration))
            .await
            .expect_err("apply must refuse");
        for error in [plan, apply] {
            assert_eq!(error.code(), Some("exists"), "{error}");
        }
        assert_eq!(history(&db, target).await, pristine);
        assert!(db.schema_migration_gate_generation(DB).is_none());
    }
}
