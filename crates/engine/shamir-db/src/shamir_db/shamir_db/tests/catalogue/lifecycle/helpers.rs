//! Shared small helpers for the catalogue lifecycle tests: boot-rejection
//! reopen loops, the flush-fault store double, and the test WASM modules.

use crate::engine::table::TableManager;
use crate::shamir_db::{ShamirDb, SystemStoreConfig};

/// Not a latency assertion: these tests need the clean shutdown to finish.
/// Windows CI runners stall every process's fsync for 10+ s at times, so any
/// wall-clock budget here is a false failure; nextest's per-test timeout is
/// the hang detector and names the test.
pub(super) const BOOT_TEST_FLUSH_BUDGET: std::time::Duration = std::time::Duration::from_secs(3600);

/// Re-open the system store expecting a boot rejection, retrying while the
/// dropped instance still holds the fjall file lock (released lazily after
/// the drop). Returns the rejection's message.
pub(super) async fn boot_rejection(path: std::path::PathBuf) -> String {
    for _ in 0..100 {
        match ShamirDb::init(SystemStoreConfig::Fjall(path.clone())).await {
            Ok(_) => panic!("boot must be rejected"),
            Err(e) => {
                let message = e.to_string();
                if !message.contains("Locked") {
                    return message;
                }
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
        }
    }
    panic!("fjall lock was not released within the retry window");
}

/// Re-open the system store after a dropped instance, retrying while background
/// repository handles (the drainer's clone) still hold the fjall file lock.
pub(super) async fn reopen(path: std::path::PathBuf) -> ShamirDb {
    for _ in 0..100 {
        match ShamirDb::init(SystemStoreConfig::Fjall(path.clone())).await {
            Ok(db) => return db,
            Err(e) if e.to_string().contains("Locked") => {
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
            Err(e) => panic!("reopen failed: {e}"),
        }
    }
    panic!("fjall lock was not released within the retry window");
}

pub(super) const TEST_WASM: &str = r#"
(module
  (memory (export "memory") 2)
  (global $bump (mut i32) (i32.const 1024))
  (func (export "shamir_alloc") (param $len i32) (result i32)
    (local $ptr i32)
    (local.set $ptr (global.get $bump))
    (global.set $bump (i32.add (global.get $bump) (local.get $len)))
    (local.get $ptr))
  (func (export "shamir_call") (param $ptr i32) (param $len i32) (result i64)
    (i64.or (i64.shl (i64.extend_i32_u (local.get $ptr)) (i64.const 32))
            (i64.extend_i32_u (local.get $len))))
)
"#;
pub(super) const TEST_WASM_REPLACEMENT: &str = r#"
(module
  (memory (export "memory") 2)
  (func (export "shamir_alloc") (param i32) (result i32) (i32.const 1024))
  (func (export "shamir_call") (param i32 i32) (result i64) (i64.const 0))
)
"#;

/// Flush-fault double: delegates every operation to an inner in-memory store
/// except `flush()`, which fails while armed. This isolates the DDL
/// durability tail (the card's fix site) from the committing write path.
///
/// EXACT REVERT COUNTERFACTUALS — the production barrier is
/// `SystemStore::flush_system_repo_durable`, which runs `repo.sync_wal()`
/// FIRST and `table.data_store_read_view().flush()` LAST:
/// - Reverting ONLY the helper's final `flush()` line (leaving sync_wal)
///   makes every rv_db_0486e3f9 FlushFaultStore test below fail: sync_wal
///   alone succeeds on the in-memory system repo, so the armed flush fault
///   is never reached and the DDL ack returns Ok.
/// - Reverting ONLY the helper's `sync_wal()` line (leaving flush) makes
///   `rv_db_0486e3f9_sync_wal_fault_propagates` fail: the armed sync_wal
///   fault fires on the removed call, so create_db would return Ok.
pub(super) mod flush_fault_store {
    use async_trait::async_trait;
    use bytes::Bytes;
    use shamir_storage::error::{DbError, DbResult};
    use shamir_storage::storage_in_memory::InMemoryStore;
    use shamir_storage::types::{KvOp, RecordKey, Store};
    use std::pin::Pin;
    use std::sync::atomic::{AtomicBool, Ordering};

    use futures::stream::Stream;

    pub struct FlushFaultStore {
        inner: InMemoryStore,
        pub armed: AtomicBool,
    }

    impl FlushFaultStore {
        pub fn new() -> Self {
            Self {
                inner: InMemoryStore::new(),
                armed: AtomicBool::new(false),
            }
        }
    }

    #[async_trait]
    impl Store for FlushFaultStore {
        async fn insert(&self, value: Bytes) -> DbResult<RecordKey> {
            self.inner.insert(value).await
        }
        async fn set(&self, key: RecordKey, value: Bytes) -> DbResult<bool> {
            self.inner.set(key, value).await
        }
        async fn get(&self, key: RecordKey) -> DbResult<Bytes> {
            self.inner.get(key).await
        }
        async fn remove(&self, key: RecordKey) -> DbResult<bool> {
            self.inner.remove(key).await
        }
        async fn transact(&self, ops: Vec<KvOp>) -> DbResult<()> {
            self.inner.transact(ops).await
        }
        fn iter_stream(
            &self,
            batch_size: usize,
        ) -> Pin<Box<dyn Stream<Item = Result<Vec<(RecordKey, Bytes)>, DbError>> + Send>> {
            self.inner.iter_stream(batch_size)
        }
        fn scan_prefix_stream(
            &self,
            prefix: Bytes,
            batch_size: usize,
        ) -> Pin<Box<dyn Stream<Item = Result<Vec<(RecordKey, Bytes)>, DbError>> + Send>> {
            self.inner.scan_prefix_stream(prefix, batch_size)
        }
        async fn flush(&self) -> DbResult<()> {
            if self.armed.load(Ordering::SeqCst) {
                Err(DbError::Storage("injected flush fault".into()))
            } else {
                Ok(())
            }
        }
    }
}

use flush_fault_store::FlushFaultStore;

/// Install a `FlushFaultStore`-backed system table on the SYSTEM repo,
/// returning the `ShamirDb` plus the armed/disarm handle. Mirrors the
/// `install_table_for_test` splice pattern used by the ACL corruption tests.
pub(super) async fn shamir_with_flush_fault_table(
    table_name: &str,
) -> (ShamirDb, std::sync::Arc<FlushFaultStore>) {
    let shamir = ShamirDb::init_memory().await.unwrap();
    let data_store = std::sync::Arc::new(FlushFaultStore::new());
    let info_store: std::sync::Arc<dyn shamir_storage::types::Store> =
        std::sync::Arc::new(shamir_storage::storage_in_memory::InMemoryStore::new());
    let system_repo = shamir.system_store().system_repo().unwrap();
    let table = TableManager::create_with_domain(
        table_name.to_string(),
        data_store.clone() as std::sync::Arc<dyn shamir_storage::types::Store>,
        info_store,
        std::sync::Arc::clone(system_repo.write_domain()),
    )
    .await
    .unwrap();
    system_repo.install_table_for_test(table_name, table);
    (shamir, data_store)
}
