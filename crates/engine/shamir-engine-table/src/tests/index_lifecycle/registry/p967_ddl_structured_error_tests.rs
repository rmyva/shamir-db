//! P1-2 (#967): DDL structured error tests.
//!
//! When a multi-phase DDL operation fails, the operation status log should
//! contain a structured `DdlOpState::Failed { detail }` entry with the
//! enriched error message, not just a plain `DbError` return.
//!
//! These tests use a `FailableSetStore` to inject failures at specific
//! points and assert the op-status log contains the structured failure state.

use crate::TableManager;
use async_trait::async_trait;
use bytes::Bytes;
use futures::Stream;
use shamir_index::base_index::backfill_pause_hook::BackfillPauseHook;
use shamir_query_types::read::{DdlOpKind, DdlOpState, DdlOpStatus};
use shamir_storage::error::{DbError, DbResult};
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::{RecordKey, Store};
use shamir_types::types::record_id::RecordId;
use std::error::Error;
use std::io::{Error as IoError, ErrorKind};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

type TestStream = Pin<Box<dyn Stream<Item = Result<Vec<(RecordKey, Bytes)>, DbError>> + Send>>;

/// `Store` wrapper that can be armed to deterministically fail exactly the
/// NEXT `set` call, then automatically disarms itself. A sticky (non-
/// self-disarming) fault would also fail the structured `Failed { detail }`
/// status write that the code under test performs immediately after the
/// injected failure (both go through the same `info_store`), so the fault
/// must be one-shot to isolate "make this ONE write fail" from "then let
/// the failure-handling code's own writes succeed".
struct FailableSetStore {
    inner: Arc<dyn Store>,
    armed: Arc<AtomicBool>,
    scan_armed: AtomicBool,
}

impl FailableSetStore {
    fn new(inner: Arc<dyn Store>) -> Self {
        Self {
            inner,
            armed: Arc::new(AtomicBool::new(false)),
            scan_armed: AtomicBool::new(false),
        }
    }
}

#[async_trait]
impl Store for FailableSetStore {
    async fn insert(&self, value: Bytes) -> DbResult<RecordKey> {
        self.inner.insert(value).await
    }
    async fn set(&self, key: RecordKey, value: Bytes) -> DbResult<bool> {
        if self.armed.swap(false, Ordering::SeqCst) {
            return Err(DbError::Io(IoError::new(
                ErrorKind::PermissionDenied,
                "injected set failure",
            )));
        }
        self.inner.set(key, value).await
    }
    async fn get(&self, key: RecordKey) -> DbResult<Bytes> {
        self.inner.get(key).await
    }
    async fn remove(&self, key: RecordKey) -> DbResult<bool> {
        self.inner.remove(key).await
    }
    fn iter_stream(&self, batch_size: usize) -> TestStream {
        self.inner.iter_stream(batch_size)
    }
    fn scan_prefix_stream(&self, prefix: Bytes, batch_size: usize) -> TestStream {
        if self.scan_armed.swap(false, Ordering::SeqCst) {
            return Box::pin(futures::stream::once(async {
                Err(DbError::Io(IoError::new(
                    ErrorKind::PermissionDenied,
                    "injected scan failure",
                )))
            }));
        }
        self.inner.scan_prefix_stream(prefix, batch_size)
    }
    async fn set_many(&self, items: Vec<(RecordKey, Bytes)>) -> DbResult<Vec<bool>> {
        self.inner.set_many(items).await
    }
    async fn remove_many(&self, keys: Vec<RecordKey>) -> DbResult<Vec<bool>> {
        self.inner.remove_many(keys).await
    }
}

#[test]
fn rv_index_2ba3b945_contextual_io_round_trip() {
    let original = DbError::Io(IoError::new(ErrorKind::PermissionDenied, "original io"));
    let contextual = shamir_index::backend::contextualize_db_error(
        original,
        "CREATE INDEX failed: original io".to_string(),
    );
    let index_error = shamir_index::backend::IndexError::from(contextual);
    assert!(index_error.to_string().contains("CREATE INDEX failed"));
    let error = DbError::from(index_error);
    assert!(error.to_string().contains("CREATE INDEX failed"));
    assert!(matches!(&error, DbError::Io(io) if io.kind() == ErrorKind::PermissionDenied));
    let mut source = error.source();
    let mut found_original = false;
    while let Some(current) = source {
        if let Some(io) = current.downcast_ref::<IoError>() {
            if io.kind() == ErrorKind::PermissionDenied && io.to_string() == "original io" {
                found_original = true;
            }
        }
        source = current.source();
    }
    assert!(
        found_original,
        "original I/O error must remain in the source chain"
    );
}

#[test]
fn rv_index_2ba3b945_index_error_source_chain() {
    let index_error = shamir_index::backend::IndexError::from(DbError::Io(IoError::new(
        ErrorKind::PermissionDenied,
        "index source",
    )));
    let mut found = None;
    let mut current = index_error.source();
    while let Some(error) = current {
        if let Some(io) = error.downcast_ref::<IoError>() {
            found = Some(io);
            break;
        }
        current = error.source();
    }
    let io =
        found.expect("original I/O error must be reachable through the IndexError source chain");
    assert_eq!(io.kind(), ErrorKind::PermissionDenied);
    assert_eq!(io.to_string(), "index source");
    assert!(
        matches!(DbError::from(index_error), DbError::Io(io) if io.kind() == ErrorKind::PermissionDenied)
    );
}

#[tokio::test]
async fn rv_index_2ba3b945_metadata_save_preserves_io() {
    let faulty = Arc::new(FailableSetStore::new(Arc::new(InMemoryStore::new())));
    let store: Arc<dyn Store> = faulty.clone();
    faulty.armed.store(true, Ordering::SeqCst);
    let error = shamir_index::persistence::save_index2_metadata(
        &shamir_index::IndexRegistry::new(),
        &store,
    )
    .await
    .unwrap_err();
    assert!(matches!(&error, DbError::Io(io) if io.kind() == ErrorKind::PermissionDenied));
    assert_eq!(error.source().unwrap().to_string(), "injected set failure");
}

#[tokio::test]
async fn rv_index_2ba3b945_injected_io_survives_index_to_engine() {
    let faulty = Arc::new(FailableSetStore::new(Arc::new(InMemoryStore::new())));
    let info_store: Arc<dyn Store> = faulty.clone();
    let data_store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let mgr = TableManager::create("rows".into(), data_store, info_store)
        .await
        .unwrap();
    let interner = mgr.interner().get().await.unwrap();
    let key = interner.touch_ind("body").unwrap().into_key();
    mgr.interner().persist().await.unwrap();
    let op = shamir_query_builder::ddl::create_index("search", "rows")
        .field("body")
        .index_type("fts")
        .build(
            &shamir_query_builder::write::field_dictionary::LocalFieldDictionary::from_pairs([(
                "body",
                shamir_query_types::read::FieldId::new(key.id()).unwrap(),
            )])
            .unwrap(),
        )
        .unwrap();
    let shamir_query_types::batch::BatchOp::CreateIndex(op) = op else {
        panic!("expected create index");
    };
    mgr.create_index_v2(&op).await.unwrap();
    let mut row = shamir_types::types::common::new_map();
    row.insert(
        key,
        shamir_types::types::value::InnerValue::Str("hello".into()),
    );
    faulty.armed.store(true, Ordering::SeqCst);
    let error = mgr
        .index2_on_insert(
            &RecordId::system("row"),
            &shamir_types::types::value::InnerValue::Map(row),
        )
        .await
        .unwrap_err();
    let source = error.source().expect("Io source survives");
    let io = source
        .downcast_ref::<IoError>()
        .expect("source is io error");
    assert_eq!(io.kind(), ErrorKind::PermissionDenied);
    assert_eq!(io.to_string(), "injected set failure");
    assert!(matches!(error, DbError::Io(_)));
}

#[tokio::test]
async fn rv_index_2ba3b945_functional_planner_propagates_scan_io() {
    let faulty = Arc::new(FailableSetStore::new(Arc::new(InMemoryStore::new())));
    let info_store: Arc<dyn Store> = faulty.clone();
    let data_store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let mgr = TableManager::create("rows".into(), data_store, info_store)
        .await
        .unwrap();
    let interner = mgr.interner().get().await.unwrap();
    interner.touch_ind("email").unwrap();
    mgr.interner().persist().await.unwrap();
    let scope =
        shamir_query_builder::write::field_dictionary::LocalFieldDictionary::from_pairs([(
            "email",
            shamir_query_types::read::FieldId::new(interner.get_ind("email").unwrap().id())
                .unwrap(),
        )])
        .unwrap();
    let op = shamir_query_builder::ddl::create_index("email_lower", "rows")
        .field("email")
        .index_type("functional")
        .functional_op("lower")
        .build(&scope)
        .unwrap();
    let shamir_query_types::batch::BatchOp::CreateIndex(op) = op else {
        panic!("expected create index");
    };
    mgr.create_index_v2(&op).await.unwrap();
    let filter =
        shamir_query_builder::filter::computed(&scope, "lower", "email", "eq", "alice").unwrap();
    let interner = mgr.interner().get().await.unwrap();
    assert!(mgr
        .try_plan_index2(&filter, interner)
        .await
        .unwrap()
        .is_some());
    faulty.scan_armed.store(true, Ordering::SeqCst);
    let result = mgr.try_plan_index2(&filter, interner).await;
    assert!(matches!(
        result,
        Err(DbError::Io(ref io))
            if io.kind() == ErrorKind::PermissionDenied && io.to_string() == "injected scan failure"
    ));
    assert!(!faulty.scan_armed.load(Ordering::SeqCst));
}

// ============================================================================
// Tests
// ============================================================================

/// #967: RENAME hash index failure writes a structured typed `Failed`.
///
/// This test injects a failure during a hash index RENAME operation and
/// asserts that the op-status log contains a `DdlOpState::Failed { fault }`
/// entry (typed, code-only — prose is never persisted).
#[tokio::test]
async fn p967_rename_hash_index_failure_writes_structured_error() {
    let faulty = Arc::new(FailableSetStore::new(
        Arc::new(InMemoryStore::new()) as Arc<dyn Store>
    ));
    let info_store: Arc<dyn Store> = Arc::clone(&faulty) as Arc<dyn Store>;
    let data_store: Arc<dyn Store> = Arc::new(InMemoryStore::new()) as Arc<dyn Store>;

    let mgr = TableManager::create(
        "default".into(),
        data_store.clone(),
        Arc::clone(&info_store),
    )
    .await
    .unwrap();

    // Create a regular hash index to rename.
    mgr.create_index("name_idx", &["name"]).await.unwrap();

    // Drop the manager to ensure persisted state.
    drop(mgr);

    // Reopen with a new manager instance.
    let mgr = TableManager::create("default".into(), data_store, Arc::clone(&info_store))
        .await
        .unwrap();

    // Mint a real op_id.
    let op_id = RecordId::system("ddl_rename_index_name_idx");

    // Install the mid-rename pause hook (fires after the tombstone is
    // written and the new index is created, before the old index is
    // dropped) — this is the EXACT point `rename_index`'s own `#967`
    // structured-error write covers (see the `drop_index(old_id)` match
    // arm), so the injected failure must land there, not on the tombstone
    // write (which returns early via `?` before that code is ever reached).
    let hook = Arc::new(BackfillPauseHook::new());
    mgr.index_manager_ref()
        .set_rename_mid_pause_hook(Some(Arc::clone(&hook)));

    let mgr_c = mgr.clone();
    let rename_task = tokio::spawn(async move {
        mgr_c
            .rename_index("name_idx", "name_idx_renamed", Some(op_id))
            .await
    });

    // Wait for the rename to park (tombstone written, new index created,
    // old index NOT yet dropped).
    hook.wait_until_parked().await;

    // Arm the one-shot fault: the very next `set` call (inside
    // `drop_index(old_id)`) will fail.
    faulty.armed.store(true, Ordering::SeqCst);

    // Release the hook — `drop_index(old_id)` now runs and hits the fault.
    hook.release();

    let result = rename_task.await.unwrap();
    assert!(
        matches!(result, Err(DbError::Io(ref io)) if io.kind() == ErrorKind::PermissionDenied),
        "rename must preserve the injected Io error"
    );

    // Read the op-status log.
    let status: Option<DdlOpStatus> =
        shamir_index::base_index::ddl_op_log::read_op_status(&info_store, &op_id)
            .await
            .expect("read_op_status should not error");

    // Assert the op_id is present in the log.
    assert!(
        status.is_some(),
        "op_id must be present in the op-status log after failure"
    );
    let status = status.unwrap();

    // Assert the structured shape matches `Failed { fault }` (§15: typed,
    // code-only — the enriched prose stays out of the persisted record).
    match status.state {
        DdlOpState::Failed { fault } => {
            assert!(
                fault.path.is_none() && fault.repo.is_none(),
                "the safe fallback fault carries no scope or path"
            );
        }
        other => panic!("Expected DdlOpState::Failed {{ fault }}, got {:?}", other),
    }

    // Assert the op_kind is correct.
    assert!(
        matches!(status.kind, DdlOpKind::RenameHashIndex { .. }),
        "op_kind must be RenameHashIndex"
    );
}

/// #967: RENAME unique hash index failure writes structured `Failed { detail }`.
///
/// This test injects a failure during a unique hash index RENAME operation
/// and asserts that the op-status log contains a structured failure entry.
#[tokio::test]
async fn p967_rename_unique_hash_index_failure_writes_structured_error() {
    let faulty = Arc::new(FailableSetStore::new(
        Arc::new(InMemoryStore::new()) as Arc<dyn Store>
    ));
    let info_store: Arc<dyn Store> = Arc::clone(&faulty) as Arc<dyn Store>;
    let data_store: Arc<dyn Store> = Arc::new(InMemoryStore::new()) as Arc<dyn Store>;

    let mgr = TableManager::create(
        "default".into(),
        data_store.clone(),
        Arc::clone(&info_store),
    )
    .await
    .unwrap();

    // Create a unique hash index to rename.
    mgr.create_unique_index("unique_name_idx", &["name"])
        .await
        .unwrap();

    // Drop the manager to ensure persisted state.
    drop(mgr);

    // Reopen with a new manager instance.
    let mgr = TableManager::create("default".into(), data_store, Arc::clone(&info_store))
        .await
        .unwrap();

    // Mint a real op_id.
    let op_id = RecordId::system("ddl_rename_unique_index_unique_name_idx");

    // Install the mid-rename pause hook — see the regular-family test above
    // for why the fault must land here (inside `drop_index`/`drop_unique_index`
    // during the second mutating step), not on the tombstone write.
    let hook = Arc::new(BackfillPauseHook::new());
    mgr.index_manager_ref()
        .set_rename_mid_pause_hook(Some(Arc::clone(&hook)));

    let mgr_c = mgr.clone();
    let rename_task = tokio::spawn(async move {
        mgr_c
            .rename_index("unique_name_idx", "unique_name_idx_renamed", Some(op_id))
            .await
    });

    hook.wait_until_parked().await;

    // Arm the one-shot fault: the very next `set` call will fail.
    faulty.armed.store(true, Ordering::SeqCst);

    hook.release();

    let result = rename_task.await.unwrap();
    assert!(
        matches!(result, Err(DbError::Io(ref io)) if io.kind() == ErrorKind::PermissionDenied),
        "rename must preserve the injected Io error"
    );

    // Read the op-status log.
    let status: Option<DdlOpStatus> =
        shamir_index::base_index::ddl_op_log::read_op_status(&info_store, &op_id)
            .await
            .expect("read_op_status should not error");

    // Assert the structured failure shape.
    assert!(
        status.is_some(),
        "op_id must be present in the op-status log after failure"
    );
    let status = status.unwrap();

    match status.state {
        DdlOpState::Failed { fault } => {
            assert!(
                fault.path.is_none() && fault.repo.is_none(),
                "the safe fallback fault carries no scope or path"
            );
        }
        other => panic!("Expected DdlOpState::Failed {{ fault }}, got {:?}", other),
    }

    assert!(
        matches!(status.kind, DdlOpKind::RenameUniqueHashIndex { .. }),
        "op_kind must be RenameUniqueHashIndex"
    );
}

/// #2836: an index2 rename that fails after begin writes a terminal Failed status.
#[tokio::test]
async fn p2836_rename_index2_post_begin_failure_writes_failed_status() {
    let faulty = Arc::new(FailableSetStore::new(
        Arc::new(InMemoryStore::new()) as Arc<dyn Store>
    ));
    let info_store: Arc<dyn Store> = faulty.clone();
    let data_store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let mgr = TableManager::create("default".into(), data_store, Arc::clone(&info_store))
        .await
        .unwrap();

    let interner = mgr.interner().get().await.unwrap();
    let field_id = match interner.touch_ind("name").unwrap() {
        shamir_types::core::interner::TouchInd::Exists(key)
        | shamir_types::core::interner::TouchInd::New(key) => key.id(),
    };
    mgr.interner().persist().await.unwrap();
    let create = shamir_query_types::admin::types::CreateIndexOp {
        create_index: "lower_name".into(),
        table: "default".into(),
        fields: vec![shamir_query_types::read::IdPath::new(vec![
            shamir_query_types::read::FieldId::new(field_id).unwrap(),
        ])
        .unwrap()],
        unique: false,
        sorted: false,
        repo: "main".into(),
        index_type: Some("functional".into()),
        fts_tokenizer: None,
        fts_language: None,
        functional_op: Some("lower".into()),
        functional_args: None,
        vector_dim: None,
        vector_metric: None,
        vector_quantization: None,
        include: Vec::new(),
        if_not_exists: false,
    };
    mgr.create_index_v2(&create).await.unwrap();

    let op_id = RecordId::system("ddl_rename_index2_lower_name");
    let hook = Arc::new(crate::index2_backfill_hook::BackfillPauseHook::new());
    mgr.set_rename_index2_mid_pause_hook(Some(Arc::clone(&hook)));

    let mgr_c = mgr.clone();
    let mut rename_task = tokio::spawn(async move {
        mgr_c
            .rename_index("lower_name", "lower_name_renamed", Some(op_id))
            .await
    });

    tokio::select! {
        result = &mut rename_task => {
            panic!("index2 rename completed before the mid pause hook fired: {result:?}");
        }
        _ = hook.wait_until_parked() => {}
    }
    // The hook is after begin and rename_entry; fail the next metadata write.
    faulty.armed.store(true, Ordering::SeqCst);
    hook.release();

    let result = rename_task.await.unwrap();
    assert!(
        matches!(result, Err(DbError::Io(ref io)) if io.kind() == ErrorKind::PermissionDenied),
        "rename must preserve the injected metadata-save error"
    );

    let status = shamir_index::base_index::ddl_op_log::read_op_status(&info_store, &op_id)
        .await
        .expect("read_op_status should not error")
        .expect("op_id must remain in the status log after failure");
    assert!(
        matches!(status.kind, DdlOpKind::RenameIndex2 { .. }),
        "op_kind must be RenameIndex2"
    );
    assert!(
        matches!(&status.state, DdlOpState::Failed { .. }),
        "post-begin failure must leave a terminal Failed status, got {:?}",
        status.state
    );
}

/// #2836: a sorted RENAME failure after begin writes terminal Failed status.
#[tokio::test]
async fn p2836_rename_sorted_post_begin_rekey_failure_writes_failed_status() {
    let faulty = Arc::new(FailableSetStore::new(
        Arc::new(InMemoryStore::new()) as Arc<dyn Store>
    ));
    let info_store: Arc<dyn Store> = faulty.clone();
    let data_store: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let mgr = TableManager::create("default".into(), data_store, Arc::clone(&info_store))
        .await
        .unwrap();
    mgr.create_sorted_index("sorted_name", &["name"])
        .await
        .unwrap();

    let op_id = RecordId::system("ddl_rename_sorted_name");
    let hook = Arc::new(BackfillPauseHook::new());
    mgr.sorted_indexes_for_test()
        .set_rename_rekey_pause_hook(Some(Arc::clone(&hook)));

    let mgr_c = mgr.clone();
    let mut rename_task = tokio::spawn(async move {
        mgr_c
            .rename_index("sorted_name", "sorted_name_renamed", Some(op_id))
            .await
    });

    tokio::select! {
        result = &mut rename_task => {
            panic!("sorted rename completed before the rekey pause hook fired: {result:?}");
        }
        _ = hook.wait_until_parked() => {}
    }

    let in_progress = shamir_index::base_index::ddl_op_log::read_op_status(&info_store, &op_id)
        .await
        .expect("read_op_status should not error")
        .expect("op_id must be present after rename begins");
    assert!(
        matches!(in_progress.state, DdlOpState::InProgress),
        "rename must be InProgress while parked, got {:?}",
        in_progress.state
    );

    faulty.scan_armed.store(true, Ordering::SeqCst);
    hook.release();

    let result = rename_task.await.unwrap();
    assert!(
        matches!(
            &result,
            Err(DbError::Io(io))
                if io.kind() == ErrorKind::PermissionDenied
                    && io.to_string().contains("injected scan failure")
                    && io.to_string().contains("RENAME SORTED INDEX")
        ),
        "rename must retain the injected, contextualized rekey error: {result:?}"
    );

    let status = shamir_index::base_index::ddl_op_log::read_op_status(&info_store, &op_id)
        .await
        .expect("read_op_status should not error")
        .expect("op_id must remain in the status log after failure");
    assert!(
        matches!(status.kind, DdlOpKind::RenameSortedIndex { .. }),
        "op_kind must be RenameSortedIndex"
    );
    assert!(
        matches!(&status.state, DdlOpState::Failed { .. }),
        "post-begin failure must leave a terminal Failed status, got {:?}",
        status.state
    );
}
