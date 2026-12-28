//! Legacy persisted Rust function regression (#2657 chunk D).
//!
//! An earlier server version persisted Rust functions as catalogue rows with
//! `lang = "rust"`, `origin = "rust-cargo"` (stamped by the old cargo build
//! path), the compiled module bytes (`wasm_b64`), their `module_hash`, the
//! original source text and the ACL meta envelope. The server no longer
//! compiles Rust, so this test seeds the row DIRECTLY at the
//! persistence/catalogue layer (`SystemStore::save_function`) with exactly the
//! field shape `db/function/management.rs` used to write — never through
//! `create_function` DDL — then exercises the function purely through the
//! public API:
//!
//! 1. boot rehydrates the legacy row into a live, callable artifact;
//! 2. `invoke_function` returns the computed result;
//! 3. `describe_function` reports the stored `lang` and `origin`;
//! 4. `export_function` returns the stored bytes + source text + hash;
//! 5. `rename_function` moves the row and the function still calls;
//! 6. a backup/restore round-trip (store directory copy) preserves the row
//!    and the function still calls after restore;
//! 7. the logical catalogue dump (`SystemStore::load_functions`) contains the
//!    row with its legacy fields intact.

use std::path::{Path, PathBuf};

use base64::Engine as _;
use shamir_db::shamir_db::SystemStoreConfig;
use shamir_db::ShamirDb;
use shamir_engine::function::{FunctionMeta, ModuleHash, Params, Security, Visibility};
use shamir_types::access::ResourceMeta;
use shamir_types::types::common::new_map;
use shamir_types::types::value::QueryValue;
use shamir_wasm_test_compiler::{compile_rust_source, TestCompileError};

use crate::wait_released::wait_released;

/// Identity of the legacy row: what an earlier version wrote.
const LEGACY_NAME: &str = "legacy_double";
const LEGACY_RENAMED: &str = "legacy_double_renamed";
const LEGACY_ORIGIN: &str = "rust-cargo";

/// The Rust source the earlier version compiled (`lang = "rust"` rows stored
/// the original text in the `source` field).
const LEGACY_SOURCE: &str = r#"use shamir::prelude::*;
#[shamir::function]
pub async fn double(_ctx: Ctx, _batch: Batch, params: Params) -> Result<Value> {
    let n: i64 = params.i64("n")?;
    Ok(Value::Int(n * 2))
}
"#;

/// Compile the legacy Rust fixture to real wasm bytes once, off the async
/// runtime, with the project-wide SKIP-on-ToolchainUnavailable pattern.
/// Returns `None` when the test must SKIP.
async fn compile_legacy_module() -> Option<Vec<u8>> {
    let src = LEGACY_SOURCE.to_string();
    let compiled = tokio::task::spawn_blocking(move || compile_rust_source(&src))
        .await
        .expect("legacy fixture compile task panicked");
    match compiled {
        Ok(bytes) => Some(bytes),
        Err(TestCompileError::ToolchainUnavailable(msg))
            if std::env::var_os("SHAMIR_REQUIRE_WASM_TOOLCHAIN").is_none() =>
        {
            eprintln!("SKIP {LEGACY_NAME} — toolchain unavailable: {msg}");
            None
        }
        Err(e) => panic!("compile legacy fixture failed: {e}"),
    }
}

/// Seed the catalogue row DIRECTLY through the system store, mirroring the
/// exact field shape `ShamirDb::create_function_with_opts` (Rust-source path)
/// used to persist: name, wasm_b64, module_hash, abi, origin, optimize, lang,
/// source, version, plus the `FunctionMeta` ACL envelope (owner/group/mode).
async fn seed_legacy_row(db: &ShamirDb, wasm: &[u8]) {
    let mut fields = new_map();
    fields.insert("name".to_string(), QueryValue::Str(LEGACY_NAME.to_string()));
    fields.insert(
        "wasm_b64".to_string(),
        QueryValue::Str(base64::engine::general_purpose::STANDARD.encode(wasm)),
    );
    fields.insert(
        "module_hash".to_string(),
        QueryValue::Str(ModuleHash::of(wasm).to_hex()),
    );
    fields.insert("abi".to_string(), QueryValue::Int(1));
    fields.insert(
        "origin".to_string(),
        QueryValue::Str(LEGACY_ORIGIN.to_string()),
    );
    fields.insert("optimize".to_string(), QueryValue::Str("auto".to_string()));
    fields.insert("lang".to_string(), QueryValue::Str("rust".to_string()));
    fields.insert(
        "source".to_string(),
        QueryValue::Str(LEGACY_SOURCE.to_string()),
    );
    fields.insert("version".to_string(), QueryValue::Int(1));
    let mut record = QueryValue::Map(fields);
    FunctionMeta::new(Visibility::Public, Security::Invoker, vec![], vec![])
        .inject_into(&mut record);
    db.system_store()
        .save_function(LEGACY_NAME, &record, &ResourceMeta::open())
        .await
        .expect("seed legacy catalogue row");
}

fn legacy_params(n: i64) -> Params {
    let mut params = Params::new();
    params.set("n", QueryValue::Int(n));
    params
}

async fn init_fjall(path: &Path) -> ShamirDb {
    ShamirDb::init(SystemStoreConfig::Fjall(path.to_path_buf()))
        .await
        .expect("open the system store")
}

/// Reopen once the dropped instance has released its stores (Windows).
async fn reopen(path: &Path) -> ShamirDb {
    wait_released(path).await;
    init_fjall(path).await
}

/// Physical backup: copy the closed store directory; restore: swap it back.
fn copy_dir(src: &Path, dst: &Path) {
    std::fs::create_dir_all(dst).expect("create backup dir");
    for entry in std::fs::read_dir(src).expect("read store dir") {
        let entry = entry.expect("dir entry");
        let target = dst.join(entry.file_name());
        if entry.file_type().expect("file type").is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), &target).expect("copy file");
        }
    }
}

#[tokio::test]
async fn legacy_rust_row_survives_upgrade_and_keeps_working() {
    let wasm = match compile_legacy_module().await {
        Some(w) => w,
        None => return,
    };
    let expected_hash = ModuleHash::of(&wasm).to_hex();
    let tmp = tempfile::tempdir().unwrap();
    let path: PathBuf = tmp.path().join("system.db");

    // ── Phase 0: seed the legacy row at the catalogue layer, then reopen so
    // boot rehydrates it (exactly the upgrade path an old store takes). ──
    {
        let db = init_fjall(&path).await;
        seed_legacy_row(&db, &wasm).await;
    }
    let db = reopen(&path).await;

    // 1. Invoke: the legacy module is live and computes.
    let result = db
        .invoke_function(LEGACY_NAME, legacy_params(21))
        .await
        .expect("legacy function must call after upgrade");
    assert_eq!(result, QueryValue::Int(42));

    // 2. Describe shows the STORED lang and origin, not defaults.
    let desc = db
        .describe_function(LEGACY_NAME)
        .await
        .expect("describe legacy function");
    assert_eq!(desc.lang, "rust");
    assert_eq!(desc.origin_claim.as_deref(), Some(LEGACY_ORIGIN));
    assert_eq!(desc.hash.as_deref(), Some(expected_hash.as_str()));

    // 3. Export returns the stored bytes + source text + hash.
    let export = db
        .export_function(LEGACY_NAME)
        .await
        .expect("export legacy function");
    assert_eq!(export.bytes, wasm);
    assert_eq!(export.source.as_deref(), Some(LEGACY_SOURCE));
    assert_eq!(export.hash, expected_hash);

    // 4. Rename works; old name gone, new name still calls and the moved row
    //    keeps its legacy fields.
    db.rename_function(LEGACY_NAME, LEGACY_RENAMED)
        .await
        .expect("rename legacy function");
    assert!(db
        .invoke_function(LEGACY_NAME, legacy_params(1))
        .await
        .is_err());
    let result = db
        .invoke_function(LEGACY_RENAMED, legacy_params(5))
        .await
        .expect("renamed legacy function must call");
    assert_eq!(result, QueryValue::Int(10));
    let moved = db
        .system_store()
        .load_function(LEGACY_RENAMED)
        .await
        .expect("load renamed row")
        .expect("renamed row persists");
    assert_eq!(moved["lang"].as_str(), Some("rust"));
    assert_eq!(moved["origin"].as_str(), Some(LEGACY_ORIGIN));
    assert_eq!(moved["module_hash"].as_str(), Some(expected_hash.as_str()));

    // 5. Backup / restore round-trip: close, copy the store directory aside,
    //    swap the copy back in as the live store, reopen.
    drop(db);
    wait_released(&path).await;
    let backup = tmp.path().join("backup.db");
    copy_dir(&path, &backup);
    let restore_path = tmp.path().join("restored.db");
    copy_dir(&backup, &restore_path);

    let db = init_fjall(&restore_path).await;

    // 5a. The row is preserved byte-for-byte in its legacy shape.
    let restored = db
        .system_store()
        .load_function(LEGACY_RENAMED)
        .await
        .expect("load restored row")
        .expect("restored row must exist");
    assert_eq!(restored["lang"].as_str(), Some("rust"));
    assert_eq!(restored["origin"].as_str(), Some(LEGACY_ORIGIN));
    assert_eq!(restored["source"].as_str(), Some(LEGACY_SOURCE));
    assert_eq!(
        restored["module_hash"].as_str(),
        Some(expected_hash.as_str())
    );
    assert_eq!(restored["name"].as_str(), Some(LEGACY_RENAMED));

    // 5b. The function still calls after restore.
    let result = db
        .invoke_function(LEGACY_RENAMED, legacy_params(3))
        .await
        .expect("legacy function must call after restore");
    assert_eq!(result, QueryValue::Int(6));

    // 6. The logical catalogue dump contains the legacy row.
    let dump = db
        .system_store()
        .load_functions()
        .await
        .expect("logical catalogue dump");
    let row = dump
        .iter()
        .find(|rec| rec["name"].as_str() == Some(LEGACY_RENAMED))
        .expect("logical dump must contain the legacy row");
    assert_eq!(row["lang"].as_str(), Some("rust"));
    assert_eq!(row["origin"].as_str(), Some(LEGACY_ORIGIN));
    assert_eq!(row["module_hash"].as_str(), Some(expected_hash.as_str()));
    assert_eq!(row["source"].as_str(), Some(LEGACY_SOURCE));
}
