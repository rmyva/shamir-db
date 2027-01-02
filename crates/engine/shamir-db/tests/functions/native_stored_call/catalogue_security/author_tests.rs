//! Regression tests for the author stamp on stored Invoker helpers.

use std::sync::Arc;

use shamir_db::shamir_db::FunctionSource;
use shamir_db::ShamirDb;
use shamir_engine::function::{CreateFunctionOptions, FunctionMeta, Security, Visibility};
use shamir_types::access::{ResourceMeta, ResourcePath};
use shamir_types::types::common::new_map;
use shamir_types::types::value::QueryValue;

use crate::native_stored_call::support::{
    invoke_as, register_native, setup, user, ActorProbe, Forward, CALLER, OWNER,
};

const AUTHOR: u64 = 3003;

fn helper_record(name: &str, security: Security, written_by: Option<u64>) -> QueryValue {
    let mut fields = new_map();
    fields.insert("name".into(), QueryValue::Str(name.into()));
    fields.insert("kind".into(), QueryValue::Str("native".into()));
    if let Some(author) = written_by {
        fields.insert("written_by".into(), QueryValue::Int(author as i64));
    }
    let mut record = QueryValue::Map(fields);
    FunctionMeta::new(Visibility::Public, security, Vec::new(), Vec::new())
        .inject_into(&mut record);
    record
}

async fn rewrite_helper(db: &ShamirDb, name: &str, written_by: Option<u64>) {
    let record = helper_record(name, Security::Invoker, written_by);
    db.system_store()
        .save_function(
            name,
            &record,
            &ResourceMeta {
                owner: user(OWNER),
                group: None,
                mode: 0o711,
            },
        )
        .await
        .unwrap_or_else(|error| panic!("catalogue {name}: {error}"));
}

async fn register_definer_and_helper(db: &ShamirDb, definer: &'static str, helper: &'static str) {
    register_native(
        db,
        helper,
        Arc::new(ActorProbe),
        user(OWNER),
        0o711,
        Security::Invoker,
        (Vec::new(), Vec::new()),
    )
    .await;
    register_native(
        db,
        definer,
        Arc::new(Forward(helper)),
        user(OWNER),
        0o711,
        Security::Definer,
        (Vec::new(), Vec::new()),
    )
    .await;
}

#[tokio::test]
async fn definer_refuses_helper_last_written_by_other() {
    let db = setup().await;
    register_definer_and_helper(&db, "author_definer_rewrite", "author_helper_rewrite").await;
    invoke_as(&db, "author_definer_rewrite", user(CALLER))
        .await
        .expect("the unmodified helper call succeeds");

    rewrite_helper(&db, "author_helper_rewrite", Some(AUTHOR)).await;

    let error = invoke_as(&db, "author_definer_rewrite", user(CALLER))
        .await
        .expect_err("a helper rewritten by a non-owner must not run under a Definer parent");
    assert!(
        error.to_string().contains("last written by"),
        "error should name the last-writer refusal, got: {error}"
    );
}

#[tokio::test]
async fn definer_allows_helper_written_by_owner() {
    let db = setup().await;
    register_definer_and_helper(&db, "author_definer_owner", "author_helper_owner").await;
    rewrite_helper(&db, "author_helper_owner", Some(OWNER)).await;

    assert_eq!(
        invoke_as(&db, "author_definer_owner", user(CALLER))
            .await
            .unwrap(),
        QueryValue::Int(OWNER as i64)
    );
}

#[tokio::test]
async fn definer_allows_legacy_helper_without_author() {
    let db = setup().await;
    register_definer_and_helper(&db, "author_definer_legacy", "author_helper_legacy").await;
    rewrite_helper(&db, "author_helper_legacy", None).await;

    assert_eq!(
        invoke_as(&db, "author_definer_legacy", user(CALLER))
            .await
            .unwrap(),
        QueryValue::Int(OWNER as i64)
    );
}

#[tokio::test]
async fn replacement_stamps_last_writer() {
    let db = setup().await;
    let wasm = wat::parse_str(
        r#"(module (memory (export "memory") 1) (func (export "shamir_alloc") (param i32) (result i32) i32.const 8) (func (export "shamir_call") (param i32 i32) (result i64) i64.const 1))"#,
    )
    .expect("module");
    let owner = user(OWNER);
    let rewriter = user(AUTHOR);

    db.create_function_with_opts_as(
        "author_stamp_fn",
        FunctionSource::Wasm(&wasm),
        CreateFunctionOptions {
            visibility: Visibility::Public,
            security: Security::Invoker,
            ..CreateFunctionOptions::default()
        },
        owner.clone(),
    )
    .await
    .expect("create author-stamped function");
    let created = db
        .system_store()
        .load_function("author_stamp_fn")
        .await
        .expect("load created row")
        .expect("created row exists");
    assert_eq!(
        created.get("written_by"),
        Some(&QueryValue::Int(OWNER as i64)),
        "creation must stamp the owner as the last writer"
    );

    db.set_resource_meta(
        &ResourcePath::function("author_stamp_fn"),
        &ResourceMeta {
            owner: owner.clone(),
            group: None,
            mode: 0o777,
        },
    )
    .await
    .expect("open function for non-owner write");

    db.create_function_with_opts_as(
        "author_stamp_fn",
        FunctionSource::Wasm(&wasm),
        CreateFunctionOptions {
            replace: true,
            visibility: Visibility::Public,
            security: Security::Invoker,
            ..CreateFunctionOptions::default()
        },
        rewriter,
    )
    .await
    .expect("plain invoker replacement by a writer");
    let replaced = db
        .system_store()
        .load_function("author_stamp_fn")
        .await
        .expect("load replaced row")
        .expect("replaced row exists");
    assert_eq!(
        replaced.get("written_by"),
        Some(&QueryValue::Int(AUTHOR as i64)),
        "replacement must stamp the new writer"
    );
}
