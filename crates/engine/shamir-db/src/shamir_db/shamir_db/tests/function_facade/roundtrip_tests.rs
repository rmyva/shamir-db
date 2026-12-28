use shamir_engine::function::{CreateFunctionOptions, ModuleHash, TierMode, LANGUAGE_VERSION};
use shamir_wasm_test_compiler::{compile_rust_source, TestCompileError};

use super::support::{annotated_wasm, create_echo, stored_row, without_key};
use crate::shamir_db::{FunctionSource, FunctionState, ShamirDb};
use crate::DbError;

const DOUBLE_SRC: &str = r#"
use shamir::prelude::*;

#[shamir::function]
pub async fn double(_ctx: Ctx, _batch: Batch, params: Params) -> Result<Value> {
    let n: i64 = params.i64("n")?;
    Ok(Value::Int(n * 2))
}
"#;

#[tokio::test]
async fn create_then_export_and_describe_report_stored_artifact() {
    let db = ShamirDb::init_memory().await.expect("init");
    let input = annotated_wasm();
    let opts = CreateFunctionOptions {
        optimize: TierMode::Now,
        ..CreateFunctionOptions::default()
    };
    db.create_function_with_opts("f", FunctionSource::Wasm(&input), opts)
        .await
        .expect("create");
    let hex = ModuleHash::of(&input).to_hex();

    let export = db.export_function("f").await.expect("export");
    assert_eq!(export.bytes, input);
    assert_eq!(export.hash, hex);
    assert_eq!(export.source, None);

    let row = stored_row(&db, "f").await;
    assert_eq!(row["module_hash"].as_str(), Some(hex.as_str()));
    assert_eq!(row["abi"].as_i64(), Some(1));
    assert_eq!(row["origin"].as_str(), Some("external"));
    assert_eq!(row["optimize"].as_str(), Some("now"));
    assert!(row.get("wasm_hash").is_none());

    let d = db.describe_function("f").await.expect("describe");
    assert_eq!(d.lang, "wasm");
    assert_eq!(d.origin_claim.as_deref(), Some("external"));
    assert_eq!(d.abi_version, Some(1));
    assert_eq!(d.hash.as_deref(), Some(hex.as_str()));
    assert_eq!(d.byte_size, Some(input.len()));
    assert_eq!(d.optimize, TierMode::Now);
    assert_eq!(d.tier_report.expect("tier report").mode, TierMode::Now);
    assert_eq!(d.state, FunctionState::Loaded);
}

#[tokio::test]
async fn export_then_create_from_exported_bytes_round_trips() {
    let db = ShamirDb::init_memory().await.expect("init");
    create_echo(&db, "a").await;
    let first = db.export_function("a").await.expect("export a");

    db.create_function_from_wasm("b", &first.bytes, false)
        .await
        .expect("create b");
    let second = db.export_function("b").await.expect("export b");

    assert_eq!(second.bytes, first.bytes);
    assert_eq!(second.hash, first.hash);
}

#[tokio::test]
async fn plain_module_defaults_abi_one_and_no_origin() {
    let db = ShamirDb::init_memory().await.expect("init");
    create_echo(&db, "plain").await;

    let d = db.describe_function("plain").await.expect("describe");
    assert_eq!(d.abi_version, Some(1));
    assert_eq!(d.origin_claim, None);
    assert!(stored_row(&db, "plain").await.get("origin").is_none());
}

#[tokio::test]
async fn rust_source_round_trips_through_export() {
    let db = ShamirDb::init_memory().await.expect("init");
    // Compile the Rust fixture in-test (production no longer compiles Rust
    // source) and upload the wasm artifact. SKIP on toolchain unavailable.
    let src = DOUBLE_SRC.to_string();
    let bytes = match tokio::task::spawn_blocking(move || compile_rust_source(&src))
        .await
        .expect("fixture compile task")
    {
        Ok(bytes) => bytes,
        Err(TestCompileError::ToolchainUnavailable(msg))
            if std::env::var_os("SHAMIR_REQUIRE_WASM_TOOLCHAIN").is_none() =>
        {
            eprintln!("SKIP rust_source_round_trips_through_export: {msg}");
            return;
        }
        Err(e) => panic!("compile failed: {e}"),
    };
    db.create_function_with_opts(
        "double",
        FunctionSource::Wasm(&bytes),
        CreateFunctionOptions::default(),
    )
    .await
    .expect("create");

    // Wasm rows store no source text: export returns bytes + hash only.
    let export = db.export_function("double").await.expect("export");
    assert_eq!(export.bytes, bytes);
    assert_eq!(export.source, None);
    assert_eq!(
        db.describe_function("double").await.expect("d").lang,
        "wasm"
    );

    db.create_function_from_wasm("copy", &export.bytes, false)
        .await
        .expect("create copy");
    let copy = db.export_function("copy").await.expect("export copy");
    assert_eq!(copy.hash, export.hash);
    assert_eq!(copy.source, None);
}

#[tokio::test]
async fn oversize_source_rejected_before_toolchain_and_stores_nothing() {
    let db = ShamirDb::init_memory().await.expect("init");
    let limit = db.wasm_engine.admission_limits().max_source_bytes;
    let source = "a".repeat(limit + 1);

    let err = db
        .create_function_from_source("big", &source, false)
        .await
        .expect_err("Rust source must be refused");

    let msg = err.to_string();
    assert!(msg.contains("Rust source is not supported"), "got: {msg}");
    assert!(db
        .system_store()
        .load_function("big")
        .await
        .expect("load")
        .is_none());
}

#[tokio::test]
async fn rename_keeps_state_and_old_name_is_gone() {
    let db = ShamirDb::init_memory().await.expect("init");
    create_echo(&db, "old").await;

    db.rename_function("old", "new").await.expect("rename");

    let d = db.describe_function("new").await.expect("describe new");
    assert_eq!(d.state, FunctionState::Loaded);
    let err = db
        .describe_function("old")
        .await
        .expect_err("old name must be gone");
    assert!(matches!(err, DbError::NotFound(_)), "got: {err}");
}

#[tokio::test]
async fn drop_removes_function_and_state_entry() {
    let db = ShamirDb::init_memory().await.expect("init");
    create_echo(&db, "gone").await;
    assert!(db.function_state.get("gone").is_some());

    assert!(db.drop_function("gone").await.expect("drop"));

    let err = db
        .describe_function("gone")
        .await
        .expect_err("dropped function");
    assert!(matches!(err, DbError::NotFound(_)), "got: {err}");
    assert!(db.function_state.get("gone").is_none());
}

#[tokio::test]
async fn shamir_source_stamps_and_describes_the_language_version() {
    let db = ShamirDb::init_memory().await.expect("init");
    let src = "@entry scalar f() -> i64 { return 1; }";
    db.create_function_with_opts(
        "sv",
        FunctionSource::Shamir(src),
        CreateFunctionOptions::default(),
    )
    .await
    .expect("create");

    let row = stored_row(&db, "sv").await;
    assert_eq!(
        row["lang_version"].as_i64(),
        Some(i64::from(LANGUAGE_VERSION))
    );

    let d = db.describe_function("sv").await.expect("describe");
    assert_eq!(d.lang, "shamir");
    assert_eq!(d.lang_version, Some(LANGUAGE_VERSION));
}

#[tokio::test]
async fn rows_without_a_recorded_version_describe_as_none() {
    let db = ShamirDb::init_memory().await.expect("init");
    // The wasm path never writes `lang_version`, matching the row shape the
    // pre-versioning catalogue left behind.
    let wasm = annotated_wasm();
    db.create_function_from_wasm("old", &wasm, false)
        .await
        .expect("create");

    let row = stored_row(&db, "old").await;
    assert!(row.get("lang_version").is_none());

    let d = db.describe_function("old").await.expect("describe");
    assert_eq!(d.lang, "wasm");
    assert_eq!(d.lang_version, None);
}

#[tokio::test]
async fn legacy_shamir_row_without_version_describes_as_none() {
    let db = ShamirDb::init_memory().await.expect("init");
    let src = "@entry scalar f() -> i64 { return 1; }";
    db.create_function_with_opts(
        "sv",
        FunctionSource::Shamir(src),
        CreateFunctionOptions::default(),
    )
    .await
    .expect("create");

    // Rewrite the row into the pre-versioning shape (no `lang_version`)
    // through the raw-record seam and describe it again.
    let row = stored_row(&db, "sv").await;
    let legacy = without_key(&row, "lang_version");
    db.system_store()
        .save_function_meta_record("sv", &legacy)
        .await
        .expect("save legacy row");

    let d = db.describe_function("sv").await.expect("describe");
    assert_eq!(d.lang, "shamir");
    assert_eq!(d.lang_version, None);
}
