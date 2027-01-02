use shamir_engine::function::CreateFunctionOptions;

use crate::access::Actor;
use crate::shamir_db::shamir_db::{FunctionSource, ShamirDb};

fn test_wasm() -> Vec<u8> {
    wat::parse_str(
        r#"(module (memory (export "memory") 1) (func (export "shamir_alloc") (param i32) (result i32) i32.const 8) (func (export "shamir_call") (param i32 i32) (result i64) i64.const 1))"#,
    )
    .expect("module")
}

#[tokio::test]
async fn name_with_line_break_is_rejected() {
    let db = ShamirDb::init_memory().await.expect("db");
    let name = "bad\nname";
    let wasm = test_wasm();
    let err = db
        .create_function_with_opts_as(
            name,
            FunctionSource::Wasm(&wasm),
            CreateFunctionOptions::default(),
            Actor::System,
        )
        .await
        .expect_err("line break in name must be rejected");
    assert!(
        err.to_string().contains("invalid function name"),
        "got: {err}"
    );
    let listed = db.list_functions().await.expect("list functions");
    assert!(!listed.iter().any(|listed_name| listed_name == name));
}

#[tokio::test]
async fn name_with_empty_component_is_rejected() {
    let db = ShamirDb::init_memory().await.expect("db");
    let wasm = test_wasm();
    let err = db
        .create_function_with_opts_as(
            "secret//f",
            FunctionSource::Wasm(&wasm),
            CreateFunctionOptions::default(),
            Actor::System,
        )
        .await
        .expect_err("empty component must be rejected");
    assert!(
        err.to_string().contains("invalid function name"),
        "got: {err}"
    );
}

#[tokio::test]
async fn name_with_overlong_component_is_rejected() {
    let db = ShamirDb::init_memory().await.expect("db");
    let name = "a".repeat(129);
    let wasm = test_wasm();
    let err = db
        .create_function_with_opts_as(
            &name,
            FunctionSource::Wasm(&wasm),
            CreateFunctionOptions::default(),
            Actor::System,
        )
        .await
        .expect_err("overlong component must be rejected");
    assert!(
        err.to_string().contains("invalid function name"),
        "got: {err}"
    );
}

#[tokio::test]
async fn name_component_of_128_chars_is_accepted() {
    let db = ShamirDb::init_memory().await.expect("db");
    let name = "a".repeat(128);
    let wasm = test_wasm();
    db.create_function_with_opts_as(
        &name,
        FunctionSource::Wasm(&wasm),
        CreateFunctionOptions::default(),
        Actor::System,
    )
    .await
    .expect("128-char component must be accepted");
    let listed = db.list_functions().await.expect("list functions");
    assert!(listed.iter().any(|listed_name| listed_name == &name));
}

#[tokio::test]
async fn dotted_name_component_is_rejected() {
    let db = ShamirDb::init_memory().await.expect("db");
    let wasm = test_wasm();
    let err = db
        .create_function_with_opts_as(
            "a/../b",
            FunctionSource::Wasm(&wasm),
            CreateFunctionOptions::default(),
            Actor::System,
        )
        .await
        .expect_err("dotted component must be rejected");
    assert!(
        err.to_string().contains("invalid function name"),
        "got: {err}"
    );
}
