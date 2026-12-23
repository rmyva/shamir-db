//! Integration tests for per-table buffer-config DDL via
//! `ShamirDb::execute`. All batch requests are built with
//! `shamir_query_builder` and round-tripped through MessagePack.

use std::path::PathBuf;
use std::time::Duration;

use shamir_db::engine::repo::repo_types::BoxRepoFactory;
use shamir_db::engine::repo::RepoConfig;
use shamir_db::engine::table::TableConfig;
use shamir_db::query::batch::{BatchError, BatchResponse};
use shamir_db::shamir_db::SystemStoreConfig;
use shamir_db::ShamirDb;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl;
use shamir_query_builder::ddl::{BufConfig, BufPatch};
use shamir_query_types::read::receipts::{BufferConfigOpKind, BufferConfigReceipt};
use shamir_query_types::read::OpSlot;
use shamir_storage::storage_membuffer::MemBufferConfig;

use crate::row_util;

/// In-process read of the persisted buffer config (independent observation
/// point alongside the typed id-20 receipt).
/// Decode the typed id-20 buffer-config receipt from a batch response.
/// The former map-valued refusal is gone: every buffer-config op answers
/// with its own typed record carrying the same persisted/echoed config.
fn buffer_receipt(resp: BatchResponse, slot: u64) -> BufferConfigReceipt {
    row_util::typed_buffer_config(&resp.results[&OpSlot(slot)].records[0])
        .unwrap_or_else(|| panic!("the buffer-config op answers with its typed id-20 receipt"))
}

async fn persisted_cfg(shamir: &ShamirDb) -> MemBufferConfig {
    let table = shamir.get_table("testdb", "main", "users").await.unwrap();
    table
        .get_buffer_config()
        .await
        .unwrap()
        .expect("buffer config must be persisted")
}

/// `MemBufferConfig` has no `PartialEq`; its `Debug` rendering lists every
/// field, so equal renderings mean equal configs.
fn assert_cfg_eq(actual: MemBufferConfig, expected: MemBufferConfig) {
    assert_eq!(format!("{actual:?}"), format!("{expected:?}"));
}

fn full_cfg_mem() -> MemBufferConfig {
    MemBufferConfig {
        max_bytes: 1_048_576,
        max_entries: 500,
        ttl_ms: Some(7000),
        flush_interval_ms: 500,
        flush_batch_size: 256,
    }
}

async fn setup_with(factory: BoxRepoFactory) -> ShamirDb {
    let shamir = ShamirDb::init_memory().await.unwrap();
    let db = shamir.create_db("testdb").await.expect("create_db");
    let repo_config = RepoConfig::new("main", factory).add_table(TableConfig::new("users"));
    db.add_repo(repo_config).await.unwrap();
    shamir
}

/// A repository whose records pass through a write buffer.
async fn setup_shamir() -> ShamirDb {
    setup_with(BoxRepoFactory::membuffer(
        BoxRepoFactory::in_memory(),
        MemBufferConfig::default(),
    ))
    .await
}

/// The refusal code of a batch holding one buffer-config change.
async fn refusal_code(shamir: &ShamirDb, mut b: Batch) -> Option<String> {
    b.id(9);
    let request = b.try_build().expect("batch request encoding");
    match shamir.execute("testdb", &request).await {
        Err(BatchError::QueryError { code, .. }) => code,
        other => panic!("the change must be refused, got {other:?}"),
    }
}

fn set_batch(config: BufConfig) -> Batch {
    let mut b = Batch::new();
    b.set_buffer_config("set", ddl::set_buffer_config("users", config).repo("main"));
    b
}

fn alter_batch(patch: BufPatch) -> Batch {
    let mut b = Batch::new();
    b.alter_buffer_config(
        "alter",
        ddl::alter_buffer_config("users", patch).repo("main"),
    );
    b
}

fn full_cfg() -> BufConfig {
    BufConfig {
        max_bytes: 1_048_576,
        max_entries: 500,
        ttl_ms: Some(7000),
        flush_interval_ms: 500,
        flush_batch_size: 256,
    }
}

#[tokio::test]
async fn a_table_without_a_write_buffer_refuses_every_change() {
    let shamir = setup_with(BoxRepoFactory::in_memory()).await;
    let expected = Some("buffer_config_no_effect".to_string());

    assert_eq!(refusal_code(&shamir, set_batch(full_cfg())).await, expected);
    let patch = BufPatch {
        max_entries: Some(10),
        ..Default::default()
    };
    assert_eq!(refusal_code(&shamir, alter_batch(patch)).await, expected);

    let table = shamir.get_table("testdb", "main", "users").await.unwrap();
    assert!(table.get_buffer_config().await.unwrap().is_none());
}

async fn reopen(catalogue: PathBuf) -> ShamirDb {
    for _ in 0..100 {
        match ShamirDb::init(SystemStoreConfig::Fjall(catalogue.clone())).await {
            Ok(shamir) => return shamir,
            Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
        }
    }
    panic!("the catalogue stayed locked");
}

async fn accept(shamir: &ShamirDb, mut b: Batch) {
    b.id(2);
    let request = b.try_build().expect("batch request encoding");
    shamir
        .execute("testdb", &request)
        .await
        .unwrap_or_else(|e| panic!("a disk repository takes a buffer config: {e}"));
}

#[tokio::test]
async fn a_repository_made_by_create_repo_has_a_buffer_also_after_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let catalogue = dir.path().join("meta");
    {
        let shamir = ShamirDb::init(SystemStoreConfig::Fjall(catalogue.clone()))
            .await
            .unwrap();
        shamir.create_db("testdb").await.expect("create_db");
        let mut b = Batch::new();
        b.id(1);
        b.create_repo("cr", ddl::create_repo("main").tables(["users"]));
        shamir
            .execute("testdb", &b.try_build().expect("batch request encoding"))
            .await
            .expect("create repo");
        accept(&shamir, set_batch(full_cfg())).await;
        shamir.flush_all().await.expect("flush");
    }

    let shamir = reopen(catalogue).await;
    let rows = shamir.system_store().load_repositories().await.unwrap();
    assert!(rows.iter().any(|row| {
        row.get("db_name").and_then(|v| v.as_str()) == Some("testdb")
            && row.get("engine").and_then(|v| v.as_str()) == Some("fjall")
    }));
    let patch = BufPatch {
        max_entries: Some(10),
        ..Default::default()
    };
    accept(&shamir, alter_batch(patch)).await;
    assert_eq!(persisted_cfg(&shamir).await.max_entries, 10);
}

#[tokio::test]
async fn write_back_members_cannot_be_changed() {
    let shamir = setup_shamir().await;
    let expected = Some("buffer_config_no_effect".to_string());

    let slow = BufConfig {
        flush_interval_ms: 1000,
        ..full_cfg()
    };
    assert_eq!(refusal_code(&shamir, set_batch(slow)).await, expected);
    let patch = BufPatch {
        flush_batch_size: Some(8),
        ..Default::default()
    };
    assert_eq!(refusal_code(&shamir, alter_batch(patch)).await, expected);
    let table = shamir.get_table("testdb", "main", "users").await.unwrap();
    assert!(table.get_buffer_config().await.unwrap().is_none());

    // Naming the value in force changes nothing and is accepted.
    let mut b = alter_batch(BufPatch {
        flush_interval_ms: Some(500),
        ..Default::default()
    });
    b.id(10);
    let receipt = buffer_receipt(
        shamir
            .execute("testdb", &b.try_build().expect("batch request encoding"))
            .await
            .unwrap_or_else(|e| panic!("the default value must be accepted: {e}")),
        0,
    );
    assert_eq!(receipt.op_kind, BufferConfigOpKind::Alter);
}

#[tokio::test]
async fn get_buffer_config_returns_null_when_unset() {
    let shamir = setup_shamir().await;

    let mut b = Batch::new();
    b.id(1);
    b.get_buffer_config("cfg", ddl::get_buffer_config("users").repo("main"));
    let resp = shamir
        .execute("testdb", &b.try_build().expect("batch request encoding"))
        .await
        .unwrap();

    let receipt = buffer_receipt(resp, 0);
    assert_eq!(receipt.table, "users");
    assert_eq!(receipt.repo, "main");
    assert_eq!(receipt.op_kind, BufferConfigOpKind::Get);
    assert_eq!(
        receipt.config,
        Some(None),
        "unset config must arrive as Some(None)"
    );
}

#[tokio::test]
async fn set_then_get_buffer_config_via_ddl() {
    let shamir = setup_shamir().await;

    // Two batches -- the batch planner doesn't introduce a
    // dependency between admin ops on the same table by default,
    // so a co-batch SET + GET would race. Realistic clients
    // serialize DDL anyway.
    let mut b = Batch::new();
    b.id(1);
    b.set_buffer_config(
        "set",
        ddl::set_buffer_config("users", full_cfg()).repo("main"),
    );
    // The SET answers with its typed id-20 receipt echoing the committed
    // config; the persisted read below confirms the same state.
    let set_receipt = buffer_receipt(
        shamir
            .execute("testdb", &b.try_build().expect("batch request encoding"))
            .await
            .unwrap_or_else(|e| panic!("the SET must succeed and echo its receipt: {e}")),
        0,
    );
    assert_eq!(set_receipt.op_kind, BufferConfigOpKind::Set);
    assert_eq!(set_receipt.table, "users");
    assert_eq!(set_receipt.repo, "main");
    assert_eq!(set_receipt.config, Some(Some(full_cfg())));
    assert_cfg_eq(persisted_cfg(&shamir).await, full_cfg_mem());

    let mut b = Batch::new();
    b.id(2);
    b.get_buffer_config("after", ddl::get_buffer_config("users").repo("main"));
    let get_receipt = buffer_receipt(
        shamir
            .execute("testdb", &b.try_build().expect("batch request encoding"))
            .await
            .unwrap_or_else(|e| panic!("the GET must succeed and echo its receipt: {e}")),
        0,
    );
    assert_eq!(get_receipt.op_kind, BufferConfigOpKind::Get);
    assert_eq!(get_receipt.config, Some(Some(full_cfg())));
}

#[tokio::test]
async fn alter_buffer_config_partial_update_via_ddl() {
    let shamir = setup_shamir().await;

    // Seed with a known full config first.
    let mut b = Batch::new();
    b.id(1);
    b.set_buffer_config(
        "set",
        ddl::set_buffer_config("users", full_cfg()).repo("main"),
    );
    // The seed answers with its typed receipt (post-mutation config).
    let seed_receipt = buffer_receipt(
        shamir
            .execute("testdb", &b.try_build().expect("batch request encoding"))
            .await
            .unwrap_or_else(|e| panic!("the SET must succeed and echo its receipt: {e}")),
        0,
    );
    assert_eq!(seed_receipt.op_kind, BufferConfigOpKind::Set);

    // Alter ONE knob -- max_entries -- and clear ttl_ms via
    // explicit null. Other knobs must keep their seeded values.
    let mut b = Batch::new();
    b.id(2);
    b.alter_buffer_config(
        "alter",
        ddl::alter_buffer_config(
            "users",
            BufPatch {
                max_entries: Some(1000),
                ttl_ms: Some(None),
                ..Default::default()
            },
        )
        .repo("main"),
    );

    // ALTER echoes the post-mutation config in its typed receipt.
    let alter_receipt = buffer_receipt(
        shamir
            .execute("testdb", &b.try_build().expect("batch request encoding"))
            .await
            .unwrap_or_else(|e| panic!("the ALTER must succeed and echo its receipt: {e}")),
        0,
    );
    assert_eq!(alter_receipt.op_kind, BufferConfigOpKind::Alter);

    let mut b = Batch::new();
    b.id(3);
    b.get_buffer_config("after", ddl::get_buffer_config("users").repo("main"));
    let get_receipt = buffer_receipt(
        shamir
            .execute("testdb", &b.try_build().expect("batch request encoding"))
            .await
            .unwrap_or_else(|e| panic!("the GET must succeed and echo its receipt: {e}")),
        0,
    );
    assert_eq!(get_receipt.op_kind, BufferConfigOpKind::Get);
    // Partial patch semantics, echoed in BOTH receipts and persisted: only
    // max_entries changed and ttl_ms was cleared explicitly; every
    // other knob keeps its seeded value.
    let patched = BufConfig {
        max_bytes: 1_048_576,
        max_entries: 1000,
        ttl_ms: None,
        flush_interval_ms: 500,
        flush_batch_size: 256,
    };
    assert_eq!(alter_receipt.config, Some(Some(patched.clone())));
    assert_eq!(get_receipt.config, Some(Some(patched)));
    assert_cfg_eq(
        persisted_cfg(&shamir).await,
        MemBufferConfig {
            max_bytes: 1_048_576,
            max_entries: 1000,
            ttl_ms: None,
            flush_interval_ms: 500,
            flush_batch_size: 256,
        },
    );
}

#[tokio::test]
async fn alter_with_omitted_ttl_keeps_existing_ttl() {
    // Confirm the three-state contract: omitting ttl_ms in the
    // patch object MUST preserve the existing TTL, not clear it.
    let shamir = setup_shamir().await;

    let mut b = Batch::new();
    b.id(1);
    b.set_buffer_config(
        "set",
        ddl::set_buffer_config("users", full_cfg()).repo("main"),
    );
    // The seed answers with its typed receipt (post-mutation config).
    let seed_receipt = buffer_receipt(
        shamir
            .execute("testdb", &b.try_build().expect("batch request encoding"))
            .await
            .unwrap_or_else(|e| panic!("the SET must succeed and echo its receipt: {e}")),
        0,
    );
    assert_eq!(seed_receipt.op_kind, BufferConfigOpKind::Set);

    let mut b = Batch::new();
    b.id(2);
    b.alter_buffer_config(
        "alter",
        ddl::alter_buffer_config(
            "users",
            BufPatch {
                max_entries: Some(9999),
                ..Default::default()
            },
        )
        .repo("main"),
    );
    let alter_receipt = buffer_receipt(
        shamir
            .execute("testdb", &b.try_build().expect("batch request encoding"))
            .await
            .unwrap_or_else(|e| panic!("the ALTER must succeed and echo its receipt: {e}")),
        0,
    );
    assert_eq!(alter_receipt.op_kind, BufferConfigOpKind::Alter);
    // Omitted ttl_ms in the patch must keep the seeded TTL (echoed in the
    // receipt and persisted).
    assert_eq!(
        alter_receipt.config,
        Some(Some(BufConfig {
            max_bytes: 1_048_576,
            max_entries: 9999,
            ttl_ms: Some(7000),
            flush_interval_ms: 500,
            flush_batch_size: 256,
        }))
    );
    assert_cfg_eq(
        persisted_cfg(&shamir).await,
        MemBufferConfig {
            max_bytes: 1_048_576,
            max_entries: 9999,
            ttl_ms: Some(7000),
            flush_interval_ms: 500,
            flush_batch_size: 256,
        },
    );
}

#[tokio::test]
async fn alter_starts_from_default_when_no_prior_config() {
    let shamir = setup_shamir().await;

    let mut b = Batch::new();
    b.id(1);
    b.alter_buffer_config(
        "alter",
        ddl::alter_buffer_config(
            "users",
            BufPatch {
                max_entries: Some(42),
                ..Default::default()
            },
        )
        .repo("main"),
    );
    let alter_receipt = buffer_receipt(
        shamir
            .execute("testdb", &b.try_build().expect("batch request encoding"))
            .await
            .unwrap_or_else(|e| panic!("the ALTER must succeed and echo its receipt: {e}")),
        0,
    );
    assert_eq!(alter_receipt.op_kind, BufferConfigOpKind::Alter);
    // With no prior config, ALTER starts from `MemBufferConfig::default()`
    // and applies only the patch (echoed in the receipt and persisted).
    let defaults = MemBufferConfig::default();
    assert_eq!(
        alter_receipt.config,
        Some(Some(BufConfig {
            max_bytes: defaults.max_bytes,
            max_entries: 42,
            ttl_ms: defaults.ttl_ms,
            flush_interval_ms: defaults.flush_interval_ms,
            flush_batch_size: defaults.flush_batch_size,
        }))
    );
    assert_cfg_eq(
        persisted_cfg(&shamir).await,
        MemBufferConfig {
            max_entries: 42,
            ..Default::default()
        },
    );
}

#[tokio::test]
async fn set_buffer_config_persists_into_info_store() {
    // After SET, a fresh GET in a new batch sees the value. This
    // also verifies the executor wrote to the right info_store
    // (otherwise the second batch would not find it).
    let shamir = setup_shamir().await;

    let mut b = Batch::new();
    b.id(1);
    b.set_buffer_config(
        "set",
        ddl::set_buffer_config("users", full_cfg()).repo("main"),
    );
    // The seed answers with its typed receipt (post-mutation config).
    let seed_receipt = buffer_receipt(
        shamir
            .execute("testdb", &b.try_build().expect("batch request encoding"))
            .await
            .unwrap_or_else(|e| panic!("the SET must succeed and echo its receipt: {e}")),
        0,
    );
    assert_eq!(seed_receipt.config, Some(Some(full_cfg())));

    let mut b = Batch::new();
    b.id(2);
    b.get_buffer_config("get", ddl::get_buffer_config("users").repo("main"));
    let get_receipt = buffer_receipt(
        shamir
            .execute("testdb", &b.try_build().expect("batch request encoding"))
            .await
            .unwrap_or_else(|e| panic!("the GET must succeed and echo its receipt: {e}")),
        0,
    );
    assert_eq!(get_receipt.config, Some(Some(full_cfg())));
    // The SET landed in the info store; the receipts and the store agree.
    assert_cfg_eq(persisted_cfg(&shamir).await, full_cfg_mem());
}

#[tokio::test]
async fn get_unknown_table_errors_cleanly() {
    let shamir = setup_shamir().await;

    let mut b = Batch::new();
    b.id(1);
    b.get_buffer_config("get", ddl::get_buffer_config("nonexistent").repo("main"));
    let resp = shamir
        .execute("testdb", &b.try_build().expect("batch request encoding"))
        .await;

    // Resolver/executor error surfaces -- the batch as a whole
    // fails (no `_ignore` semantics yet). Either Err(_) or an
    // empty/missing result entry both indicate the op didn't
    // silently succeed against a phantom table.
    if let Ok(r) = resp {
        assert!(
            !r.results.contains_key(&OpSlot(0)) || r.results[&OpSlot(0)].records.is_empty(),
            "phantom table must not produce a success record"
        );
    }
}
