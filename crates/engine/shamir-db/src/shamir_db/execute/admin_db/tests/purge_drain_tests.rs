//! #2613: a purge whose journal tail drain fails at the history application
//! boundary is refused, and the same request succeeds after the fault is
//! disarmed. The fault is a REAL store fault — data-keyed `transact` calls
//! fail — not a task-local simulation, and the metadata keys (the purge
//! marker, the floor) still go through, so the old `set`-only marker path
//! would have answered success and is caught by the `purge_through() == 0`
//! assertion on the refused attempt.

use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

use bytes::Bytes;
use futures::Stream;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl;
use shamir_query_builder::write::{doc, insert};
use shamir_query_types::admin::PurgeScope;
use shamir_storage::error::{DbError, DbResult};
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::{KvOp, RecordKey, Store};
use shamir_tx::MvccStore;

use crate::engine::repo::{BoxRepoFactory, RepoConfig};
use crate::engine::table::table_manager::table_token_for;
use crate::engine::table::TableConfig;
use crate::shamir_db::dict_scope::field_scope;
use crate::ShamirDb;

/// The history store of the swapped table: forwards everything, but a
/// `transact` touching a data key (a version key is nine bytes or more; the
/// two-byte metadata keys are exempt) fails while armed, counting the hits.
struct DrainFaultStore {
    inner: Arc<dyn Store>,
    armed: AtomicBool,
    hits: AtomicU64,
}

impl DrainFaultStore {
    fn data_op(ops: &[KvOp]) -> bool {
        ops.iter().any(|op| match op {
            KvOp::Set(key, _) | KvOp::Remove(key) => key.as_ref().len() >= 9,
        })
    }
}

impl Store for DrainFaultStore {
    async fn insert(&self, value: Bytes) -> DbResult<RecordKey> {
        self.inner.insert(value).await
    }

    async fn set(&self, key: RecordKey, value: Bytes) -> DbResult<bool> {
        self.inner.set(key, value).await
    }

    async fn get(&self, key: RecordKey) -> DbResult<Bytes> {
        self.inner.get(key).await
    }

    async fn get_many(&self, keys: Vec<RecordKey>) -> DbResult<Vec<Option<Bytes>>> {
        self.inner.get_many(keys).await
    }

    async fn remove(&self, key: RecordKey) -> DbResult<bool> {
        self.inner.remove(key).await
    }

    async fn transact(&self, ops: Vec<KvOp>) -> DbResult<()> {
        if Self::data_op(&ops) && self.armed.load(Ordering::Acquire) {
            self.hits.fetch_add(1, Ordering::Relaxed);
            return Err(DbError::Internal(
                "injected history application failure".into(),
            ));
        }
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
}

async fn home() -> ShamirDb {
    let home = ShamirDb::init_memory().await.unwrap();
    home.create_db("app").await.expect("create_db");
    home.add_repo(
        "app",
        RepoConfig::new("main", BoxRepoFactory::in_memory()).add_table(TableConfig::new("rows")),
    )
    .await
    .expect("add_repo");
    home
}

fn purge_request() -> crate::query::batch::BatchRequest {
    let mut b = Batch::new();
    b.id(7);
    b.purge_history(
        "ph",
        ddl::purge_history("rows", PurgeScope::OlderThanAge { age_secs: 0 })
            .hmac("dummy")
            .build()
            .expect("build PurgeHistory"),
    );
    b.try_build().expect("batch request encoding")
}

#[tokio::test]
async fn a_purge_refused_on_a_real_history_application_fault_succeeds_after_retry() {
    let home = home().await;
    let db = home.get_db("app").expect("db exists");
    let repo = db.get_repo("main").expect("repo exists");

    // The background drainer must not drain the insert before the fault is
    // in place; release any in-flight pass first, then hold new ones off.
    if let Ok(guard) = repo.drainer().pause().acquire().await {
        drop(guard);
    }
    repo.core()
        .background_drainer_disabled
        .store(true, Ordering::Release);

    // Force the table and its MvccStore, then write one row through the
    // real builder path so the journal has an undrained tail.
    home.get_table("main", "rows").await.expect("table exists");
    let scope = field_scope(&home, "app", "main", &["marker"]).await;
    let mut batch = Batch::new();
    batch.scopes([scope.scope.clone()]);
    batch
        .try_insert(
            "ins",
            insert("rows").row(doc().set("marker", "kept").unwrap()),
            scope.resolver.as_ref(),
        )
        .unwrap();
    home.execute("app", &batch.try_build().expect("batch"))
        .await
        .expect("insert");

    // Swap the table's MvccStore for one whose history store fails data
    // `transact` calls while armed; metadata writes (the marker) succeed.
    let token = table_token_for("rows");
    let original = {
        let entry = repo.per_table_mvcc().get_sync(&token).expect("mvcc entry");
        entry.history_store().clone()
    };
    let gate = repo.tx_gate().await.expect("gate");
    let fault = Arc::new(DrainFaultStore {
        inner: original,
        armed: AtomicBool::new(true),
        hits: AtomicU64::new(0),
    });
    let faulty = Arc::new(MvccStore::new(
        Arc::clone(&fault) as Arc<dyn Store>,
        Arc::clone(&gate),
    ));
    if let Some(mut entry) = repo.per_table_mvcc().get_sync(&token) {
        *entry.get_mut() = Arc::clone(&faulty);
    }

    let target = gate.last_committed().max(gate.orphan_max());
    assert!(
        gate.durable_watermark() < target,
        "fixture precondition: the inserted version is not yet durable in history"
    );

    // The purge must be refused: the drain hits the real fault.
    let failed = home.execute("app", &purge_request()).await;
    assert!(failed.is_err(), "the purge must be refused: {failed:?}");
    assert!(
        fault.hits.load(Ordering::Relaxed) >= 1,
        "the injected history application fault was actually hit"
    );
    assert_eq!(
        faulty.purge_through().await.unwrap(),
        0,
        "a refused purge records no marker: the old set-only marker would have leaked success"
    );

    // Disarm and retry the SAME request: the drain now applies, durability
    // reaches the captured high water, and the purge answers with a marker.
    fault.armed.store(false, Ordering::Release);
    let ok = home.execute("app", &purge_request()).await;
    assert!(ok.is_ok(), "the retried purge succeeds: {ok:?}");
    assert!(
        gate.durable_watermark() >= target,
        "the successful drain carried the tail into durable history"
    );
    assert_eq!(
        faulty.purge_through().await.unwrap(),
        target,
        "the successful purge records the captured high water"
    );
}
