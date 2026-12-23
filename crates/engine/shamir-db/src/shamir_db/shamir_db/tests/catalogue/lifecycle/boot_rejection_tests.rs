//! Boot-rejection tests: missing parent repository and builtin name
//! collisions must be detected at startup.

use super::helpers::{boot_rejection, BOOT_TEST_FLUSH_BUDGET, TEST_WASM};
use crate::access::{Actor, ResourceMeta};
use crate::shamir_db::shamir_db::{ArtifactKind, KIND_FIELD};
use crate::shamir_db::{ShamirDb, SystemStoreConfig};
use base64::Engine;
use shamir_types::types::common::new_map;
use shamir_types::types::value::QueryValue;

#[tokio::test]
async fn rv_db_a7a29b02_boot_rejects_missing_parent_repository() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("system.redb");
    let db = ShamirDb::init(SystemStoreConfig::Fjall(path.clone()))
        .await
        .unwrap();
    db.system_store()
        .save_repository(
            "missing_parent",
            "orphan_repo",
            "in_memory",
            None,
            &ResourceMeta::open(),
            None,
        )
        .await
        .unwrap();
    db.system_store()
        .flush_buffers_with_quiesce_timeout(BOOT_TEST_FLUSH_BUDGET)
        .await
        .unwrap();
    drop(db);
    let error = boot_rejection(path).await;
    assert!(
        error.contains("missing_parent/orphan_repo"),
        "unexpected boot error: {error}"
    );
}

#[tokio::test]
async fn rv_db_d378c582_boot_rejects_builtin_name_collision() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("system.redb");
    let db = ShamirDb::init(SystemStoreConfig::Fjall(path.clone()))
        .await
        .unwrap();
    let wasm = wat::parse_str(TEST_WASM).unwrap();
    let mut row = new_map();
    row.insert("name".into(), QueryValue::Str("argon2id".into()));
    row.insert(
        "wasm_b64".into(),
        QueryValue::Str(base64::engine::general_purpose::STANDARD.encode(wasm)),
    );
    row.insert(KIND_FIELD.into(), ArtifactKind::Wasm.as_query_value());
    db.system_store()
        .save_function(
            "argon2id",
            &QueryValue::Map(row),
            &ResourceMeta::owned_enforced(Actor::User(41)),
        )
        .await
        .unwrap();
    db.system_store()
        .flush_buffers_with_quiesce_timeout(BOOT_TEST_FLUSH_BUDGET)
        .await
        .unwrap();
    drop(db);
    let error = boot_rejection(path).await;
    assert!(
        error.contains("collides with a builtin"),
        "unexpected boot error: {error}"
    );
}
