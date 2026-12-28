//! Source-payload lang gates for the function family: a `source` payload must
//! name `lang = "shamir"` exactly (no lang and `lang = "rust"` are refused
//! with the build-and-upload-wasm guidance), and migration reconciliation
//! matches a stored source row only when the op's explicit lang is equal.
//! The wasm neighbour path stays lang-free.

use shamir_query_builder::ddl;
use shamir_query_types::batch::BatchOp;

use super::super::super::helpers::on_big_stack;
use super::super::crash_tests::{journal_prefix, reopen, CrashWindow};
use super::super::helpers::{
    apply_request, body, create_function, identity, persistent_owner_db, run_apply, run_op,
    run_plan,
};
use crate::query::batch::BatchError;
use crate::types::value::QueryValue;
use crate::ShamirDb;

const SHAMIR_SOURCE: &str = "@entry procedure five() -> i64 { return 5; }";
const NEXT: &str = "lang_gate_next_function";

fn message(error: &BatchError) -> &str {
    match error {
        BatchError::QueryError { message, .. } => message,
        other => panic!("expected a query refusal, got {other:?}"),
    }
}

fn shamir_source_function(name: &str) -> BatchOp {
    ddl::create_function(name)
        .source("shamir", SHAMIR_SOURCE)
        .build()
        .unwrap()
}

async fn function_row(db: &ShamirDb, name: &str) -> Option<QueryValue> {
    super::super::helpers::bounded("load function row", db.system_store().load_function(name))
        .await
        .unwrap()
}

#[tokio::test]
async fn source_without_lang_is_refused_with_the_shamir_hint() {
    let (_dir, db) = persistent_owner_db().await;
    // The builder's two-arg `.source(lang, src)` always names a lang, so
    // the no-lang wire shape is built directly here.
    let op = BatchOp::CreateFunction(shamir_query_types::admin::CreateFunctionOp {
        create_function: "no_lang".into(),
        source: Some(SHAMIR_SOURCE.into()),
        wasm: None,
        replace: false,
        visibility: None,
        security: None,
        secret_grants: Vec::new(),
        net_grants: Vec::new(),
        lang: None,
        optimize: None,
        hmac: None,
    });
    let direct = run_op(&db, op.clone())
        .await
        .expect_err("source without lang must be refused");
    assert!(
        message(&direct).contains("lang is required for source; accepted value: \"shamir\""),
        "{direct}"
    );
    // The migration preflight shares the direct-create refusal.
    let migration = body("no-lang-gate", 1, [op]);
    let planned = run_plan(&db, identity(&db).await, &migration)
        .await
        .expect_err("plan must refuse source without lang");
    assert_eq!(message(&planned), message(&direct), "{planned}");
}

#[tokio::test]
async fn source_lang_rust_is_refused_with_the_wasm_guidance() {
    let (_dir, db) = persistent_owner_db().await;
    let op = ddl::create_function("rust_lang")
        .source("rust", SHAMIR_SOURCE)
        .build()
        .unwrap();
    let direct = run_op(&db, op.clone())
        .await
        .expect_err("lang rust source must be refused");
    assert!(
        message(&direct).contains("wasm32-unknown-unknown"),
        "{direct}"
    );
    let migration = body("rust-lang-gate", 1, [op]);
    let planned = run_plan(&db, identity(&db).await, &migration)
        .await
        .expect_err("plan must refuse lang rust source");
    assert_eq!(message(&planned), message(&direct), "{planned}");
}

/// The validator registration wire shares the function lang gate: a
/// `source` payload without an explicit `lang` is refused with the same
/// coded hint (unit: `admin_validator` mirrors `admin_function_wire`).
#[tokio::test]
async fn validator_source_without_lang_is_refused_with_the_shamir_hint() {
    let (_dir, db) = persistent_owner_db().await;
    // The builder's two-arg `.source(lang, src)` always names a lang, so
    // the no-lang wire shape is built directly here.
    let op = BatchOp::CreateValidator(shamir_query_types::admin::CreateValidatorOp {
        create_validator: "no_lang_guard".into(),
        lang: None,
        source: Some(SHAMIR_SOURCE.into()),
        wasm: None,
        replace: false,
        hmac: None,
    });
    let direct = run_op(&db, op)
        .await
        .expect_err("validator source without lang must be refused");
    assert!(
        message(&direct).contains("lang is required for source; accepted value: \"shamir\""),
        "{direct}"
    );
}

/// A committed shamir-source create resumes only when the replayed op names
/// the same explicit lang and source; a differing body fails closed instead
/// of silently matching the stored row.
#[test]
fn shamir_source_create_resume_requires_an_equal_lang_op() {
    on_big_stack(|| async {
        let (dir, db) = persistent_owner_db().await;
        let create = shamir_source_function("lang_gate_source_fn");
        let migration = body(
            "lang-gate-source-crash",
            1,
            [create.clone(), create_function(NEXT)],
        );
        journal_prefix(&db, &migration, Some(create), CrashWindow::AfterEffect).await;
        let db = reopen(&dir, db).await;
        // The committed effect is present; resume must match it exactly.
        assert!(function_row(&db, "lang_gate_source_fn").await.is_some());
        let target = identity(&db).await;
        let replayed = run_apply(&db, apply_request(target, None, 1, &migration))
            .await
            .expect("equal-lang op matches the stored row");
        assert_eq!(replayed["status"].as_str(), Some("applied"));
        assert!(function_row(&db, NEXT).await.is_some());

        // A stored row written by a *different* payload kind (wasm, so
        // lang "wasm") must not match a replayed shamir-source op.
        let (dir, db) = persistent_owner_db().await;
        let create = shamir_source_function("lang_gate_source_fn");
        let migration = body(
            "lang-gate-source-crash-2",
            1,
            [create, create_function(NEXT)],
        );
        // The committed effect is a wasm create of the same name, so the
        // catalogue row's lang is "wasm" while the migration op says
        // "shamir": checksums stay consistent, only matching drifts.
        journal_prefix(
            &db,
            &migration,
            Some(create_function("lang_gate_source_fn")),
            CrashWindow::AfterEffect,
        )
        .await;
        let db = reopen(&dir, db).await;
        let target = identity(&db).await;
        let error = run_apply(&db, apply_request(target, None, 1, &migration))
            .await
            .expect_err("the stored wasm row must not match a shamir-source op");
        assert!(
            message(&error).contains("does not match the request"),
            "{error}"
        );
    });
}

/// Neighbour path: a wasm create still needs no lang, directly and in a
/// migration.
#[tokio::test]
async fn wasm_create_still_works_without_lang() {
    let (_dir, db) = persistent_owner_db().await;
    run_op(&db, create_function("lang_free_wasm"))
        .await
        .unwrap();
    let migration = body(
        "wasm-no-lang",
        1,
        [create_function("lang_free_wasm_migration")],
    );
    let applied = run_apply(&db, apply_request(identity(&db).await, None, 0, &migration))
        .await
        .expect("wasm create without lang must apply");
    assert_eq!(applied["status"].as_str(), Some("applied"));
    assert!(function_row(&db, "lang_free_wasm_migration")
        .await
        .is_some());
}
