//! #2836 — the status of an index operation of which nothing goes on: a refused
//! rename leaves none and can be sent again, a drop that has dropped nothing has
//! a final one.

use shamir_engine::table::ddl_op_log;
use shamir_engine::table::index2_backfill_hook::BackfillPauseHook;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl;
use shamir_query_types::batch::{BatchOp, BatchRequest};
use shamir_query_types::read::DdlOpState;
use shamir_types::types::record_id::RecordId;

use async_trait::async_trait;
use bytes::Bytes;
use futures::Stream;
use shamir_storage::error::DbError;
use shamir_storage::types::{RecordKey, Store};
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use crate::engine::repo::repo_types::BoxRepoFactory;
use crate::engine::repo::RepoConfig;
use crate::engine::table::{TableConfig, TableManager};
use crate::ShamirDb;

async fn db_with_index() -> (ShamirDb, TableManager) {
    let shamir = ShamirDb::init_memory().await.unwrap();
    shamir.create_db("testdb").await.unwrap();
    let repo =
        RepoConfig::new("main", BoxRepoFactory::in_memory()).add_table(TableConfig::new("items"));
    shamir.add_repo("testdb", repo).await.unwrap();
    let db = shamir.get_db("testdb").unwrap();
    let table = db.get_table("main", "items").await.unwrap();
    table.create_index("by_city", &["city"]).await.unwrap();
    (shamir, table)
}

fn request(op: BatchOp) -> BatchRequest {
    let mut batch = Batch::new();
    batch.op("op", op);
    batch.try_build().expect("batch request encoding")
}

fn rename(from: &str, to: &str, id: RecordId) -> BatchRequest {
    let op = ddl::rename_index("items", from, to).request_id(id);
    request(op.build())
}

fn drop_city(id: RecordId) -> BatchRequest {
    let op = ddl::drop_index("by_city", "items").request_id(id);
    request(op.hmac("test").build().expect("build op"))
}

async fn state(table: &TableManager, id: RecordId) -> Option<DdlOpState> {
    let status = ddl_op_log::read_op_status(&table.info_store_for_test(), &id).await;
    status.unwrap().map(|status| status.state)
}

type TestStream = Pin<Box<dyn Stream<Item = Result<Vec<(RecordKey, Bytes)>, DbError>> + Send>>;

/// Counts repeated writes of the initial status bytes per DDL op id. An
/// operation's first value is InProgress; an identical rewrite is the
/// duplicate admission regression this test guards against.
struct CountingStatusStore {
    inner: std::sync::Arc<dyn Store>,
    tracked_key: RecordKey,
    first_status_value: Mutex<Option<Bytes>>,
    in_progress_writes: AtomicUsize,
}

impl CountingStatusStore {
    fn new(inner: std::sync::Arc<dyn Store>, op_id: RecordId) -> Self {
        Self {
            inner,
            tracked_key: ddl_op_log::op_status_key(&op_id),
            first_status_value: Mutex::new(None),
            in_progress_writes: AtomicUsize::new(0),
        }
    }

    fn in_progress_writes(&self) -> usize {
        self.in_progress_writes.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl Store for CountingStatusStore {
    async fn insert(&self, value: Bytes) -> shamir_storage::error::DbResult<RecordKey> {
        self.inner.insert(value).await
    }

    async fn set(&self, key: RecordKey, value: Bytes) -> shamir_storage::error::DbResult<bool> {
        if key == self.tracked_key {
            let mut first_value = self.first_status_value.lock().unwrap();
            match first_value.as_ref() {
                Some(first) if first == &value => {
                    self.in_progress_writes.fetch_add(1, Ordering::SeqCst);
                }
                Some(_) => {}
                None => {
                    *first_value = Some(value.clone());
                    self.in_progress_writes.fetch_add(1, Ordering::SeqCst);
                }
            }
        }
        self.inner.set(key, value).await
    }

    async fn get(&self, key: RecordKey) -> shamir_storage::error::DbResult<Bytes> {
        self.inner.get(key).await
    }

    async fn remove(&self, key: RecordKey) -> shamir_storage::error::DbResult<bool> {
        self.inner.remove(key).await
    }

    fn iter_stream(&self, batch_size: usize) -> TestStream {
        self.inner.iter_stream(batch_size)
    }

    fn scan_prefix_stream(&self, prefix: Bytes, batch_size: usize) -> TestStream {
        self.inner.scan_prefix_stream(prefix, batch_size)
    }

    async fn set_many(
        &self,
        items: Vec<(RecordKey, Bytes)>,
    ) -> shamir_storage::error::DbResult<Vec<bool>> {
        self.inner.set_many(items).await
    }

    async fn remove_many(
        &self,
        keys: Vec<RecordKey>,
    ) -> shamir_storage::error::DbResult<Vec<bool>> {
        self.inner.remove_many(keys).await
    }
}

async fn db_with_counted_info_store(
    op_id: RecordId,
) -> (ShamirDb, TableManager, std::sync::Arc<CountingStatusStore>) {
    let shamir = ShamirDb::init_memory().await.unwrap();
    shamir.create_db("testdb").await.unwrap();
    let repo_config =
        RepoConfig::new("main", BoxRepoFactory::in_memory()).add_table(TableConfig::new("items"));
    shamir.add_repo("testdb", repo_config).await.unwrap();

    let db = shamir.get_db("testdb").unwrap();
    let repo = db.get_repo("main").unwrap();
    let original = repo.get_table("items").await.unwrap();
    let info_store = std::sync::Arc::new(CountingStatusStore::new(
        original.info_store_for_test(),
        op_id,
    ));
    let replacement = TableManager::create_with_domain(
        "items".to_string(),
        original.data_store_for_test().clone(),
        info_store.clone() as std::sync::Arc<dyn Store>,
        std::sync::Arc::clone(repo.write_domain()),
    )
    .await
    .unwrap()
    .with_interner(repo.repo_interner().await.unwrap());
    repo.install_table_for_test("items", replacement);
    let table = repo.get_table("items").await.unwrap();
    table.create_index("by_city", &["city"]).await.unwrap();
    (shamir, table, info_store)
}

async fn run_overlapping_drops(
    shamir: &ShamirDb,
    requests: &[BatchRequest; 2],
    in_progress_writes: Option<&CountingStatusStore>,
) {
    let repo = shamir.get_db("testdb").unwrap().get_repo("main").unwrap();
    let contended = std::sync::Arc::new(tokio::sync::Notify::new());
    repo.write_domain()
        .install_contended_admission_for_test(std::sync::Arc::clone(&contended));
    let turn = repo.write_domain().admit().await.unwrap();

    let mut first = Box::pin(shamir.execute("testdb", &requests[0]));
    tokio::select! {
        biased;
        _ = contended.notified() => {},
        _ = &mut first => panic!("first DROP handler completed before reaching repo admission"),
    }
    let mut second = Box::pin(shamir.execute("testdb", &requests[1]));
    tokio::select! {
        biased;
        _ = contended.notified() => {},
        _ = &mut second => panic!("second DROP handler completed before reaching repo admission"),
    }

    drop(turn);
    let (first, second) = tokio::join!(first, second);
    first.unwrap();
    second.unwrap();
    if let Some(in_progress_writes) = in_progress_writes {
        assert_eq!(
            in_progress_writes.in_progress_writes(),
            1,
            "same-id duplicate DROP must write exactly one InProgress status"
        );
    }
}

/// Red while the status was written before the rename was checked: it said "in
/// progress" for ever, and the same request was answered from it.
#[tokio::test]
async fn a_refused_rename_can_be_sent_again() {
    let (shamir, table) = db_with_index().await;
    table.create_index("taken", &["other"]).await.unwrap();

    let not_there = RecordId::new();
    let occupied = RecordId::new();
    for (request, id) in [
        (rename("absent", "found", not_there), not_there),
        (rename("by_city", "taken", occupied), occupied),
    ] {
        assert!(shamir.execute("testdb", &request).await.is_err());
        assert_eq!(state(&table, id).await, None);
    }

    table.create_index("absent", &["third"]).await.unwrap();
    assert!(table.drop_index("taken", None).await.unwrap());
    for (request, id, new_name) in [
        (rename("absent", "found", not_there), not_there, "found"),
        (rename("by_city", "taken", occupied), occupied, "taken"),
    ] {
        shamir.execute("testdb", &request).await.unwrap();
        let state = state(&table, id).await;
        assert!(
            matches!(state, Some(DdlOpState::Succeeded { .. })),
            "{state:?}"
        );
        assert!(table.index_exists(new_name).await);
    }
}

/// A regular RENAME refused by Phase D clears the matching InProgress record,
/// so the identical request id can reach the public dispatch path again.
#[tokio::test]
async fn regular_busy_rename_retries_through_dispatch_with_same_request_id() {
    let (shamir, table) = db_with_index().await;
    let db = shamir.get_db("testdb").unwrap();
    let repo = db.get_repo("main").unwrap();
    let gate = repo.tx_gate().await.unwrap();
    let op_id = RecordId::new();
    let request = rename("by_city", "by_city_new", op_id);
    let phase_d = Arc::new(BackfillPauseHook::new());
    table.set_phase_d_pause_hook(Some(Arc::clone(&phase_d)));

    let first_shamir = shamir.clone();
    let first_request = request.clone();
    let mut first =
        tokio::spawn(async move { first_shamir.execute("testdb", &first_request).await });
    tokio::select! {
        result = &mut first => panic!("rename returned before Phase D paused: {result:?}"),
        _ = phase_d.wait_until_parked() => {}
    }
    assert!(matches!(
        state(&table, op_id).await,
        Some(DdlOpState::InProgress)
    ));

    let mut orphan = gate.assign_next_version_guarded();
    let orphan_version = orphan.version();
    orphan.wal_accepted();
    drop(orphan);
    phase_d.release();

    let first_error = first.await.unwrap().unwrap_err();
    assert!(
        format!("{first_error:?}").contains("commit that broke off"),
        "expected the Phase D ServerBusy refusal, got {first_error:?}"
    );
    // The test created the orphan directly, so model the drainer settling its
    // ticket after the refusal point; no wall-clock wait is involved.
    gate.complete_orphaned_post_wal(orphan_version);
    gate.forget_orphaned_post_wal(orphan_version);
    assert!(table.index_exists("by_city").await);
    assert!(!table.index_exists("by_city_new").await);
    assert_eq!(state(&table, op_id).await, None);

    // The hook is table-scoped, so remove it before the same request retries
    // Phase D; otherwise the retry would park at the old rendezvous again.
    table.set_phase_d_pause_hook(None);
    shamir.execute("testdb", &request).await.unwrap();
    assert!(!table.index_exists("by_city").await);
    assert!(table.index_exists("by_city_new").await);
    assert!(matches!(
        state(&table, op_id).await,
        Some(DdlOpState::Succeeded { .. })
    ));
}

/// Nothing is to be done, and that is a success. Red while such a rename stayed
/// "in progress".
#[tokio::test]
async fn a_rename_to_the_same_name_has_a_final_status() {
    let (shamir, table) = db_with_index().await;
    let id = RecordId::new();
    let request = rename("by_city", "by_city", id);
    shamir.execute("testdb", &request).await.unwrap();
    let state = state(&table, id).await;
    assert!(
        matches!(state, Some(DdlOpState::Succeeded { .. })),
        "{state:?}"
    );
}

/// Both have found the index and wait for their turn; the second one has nothing
/// left to drop. Red while its status stayed "in progress".
#[tokio::test]
async fn a_drop_that_finds_nothing_left_has_a_final_status() {
    let (shamir, table) = db_with_index().await;
    let ids = [RecordId::new(), RecordId::new()];
    let requests = ids.map(drop_city);
    run_overlapping_drops(&shamir, &requests, None).await;

    let (mut succeeded, mut failed) = (0, 0);
    for id in ids {
        match state(&table, id).await {
            Some(DdlOpState::Succeeded { .. }) => succeeded += 1,
            Some(DdlOpState::Failed { .. }) => failed += 1,
            other => panic!("{other:?}"),
        }
    }
    assert_eq!((succeeded, failed), (1, 1));
}

/// Deterministically replay an overlapping DROP with the same request id.
#[tokio::test]
async fn overlapping_drop_with_same_request_id_replays_final_status() {
    let id = RecordId::new();
    let (shamir, table, status_store) = db_with_counted_info_store(id).await;
    let requests = [drop_city(id), drop_city(id)];
    run_overlapping_drops(&shamir, &requests, Some(&status_store)).await;

    assert!(matches!(
        state(&table, id).await,
        Some(DdlOpState::Succeeded { .. })
    ));
    assert!(!table.index_exists("by_city").await);
}

/// Duplicate RENAME requests with one id must replay after the first rename.
#[tokio::test]
async fn overlapping_rename_with_same_request_id_replays_final_status() {
    let (shamir, table) = db_with_index().await;
    let id = RecordId::new();
    let requests = [rename("by_city", "city", id), rename("by_city", "city", id)];
    let repo = shamir.get_db("testdb").unwrap().get_repo("main").unwrap();
    let contended = std::sync::Arc::new(tokio::sync::Notify::new());
    repo.write_domain()
        .install_contended_admission_for_test(std::sync::Arc::clone(&contended));
    let turn = repo.write_domain().admit().await.unwrap();
    let mut first = Box::pin(shamir.execute("testdb", &requests[0]));
    tokio::select! {
        biased;
        _ = contended.notified() => {},
        _ = &mut first => panic!("first RENAME handler completed before reaching repo admission"),
    }
    let mut second = Box::pin(shamir.execute("testdb", &requests[1]));
    tokio::select! {
        biased;
        _ = contended.notified() => {},
        _ = &mut second => panic!("second RENAME handler completed before reaching repo admission"),
    }
    drop(turn);
    let (first, second) = tokio::join!(first, second);
    first.unwrap();
    second.unwrap();

    assert!(matches!(
        state(&table, id).await,
        Some(DdlOpState::Succeeded { .. })
    ));
    assert!(!table.index_exists("by_city").await);
    assert!(table.index_exists("city").await);
}

/// A DROP that fails before mutation does not leave a status behind.
#[tokio::test]
async fn drop_of_missing_index_returns_error_without_status() {
    let (shamir, table) = db_with_index().await;
    let id = RecordId::new();
    let op = ddl::drop_index("missing", "items").request_id(id);
    let request = request(op.hmac("test").build().expect("build op"));

    assert!(shamir.execute("testdb", &request).await.is_err());
    assert_eq!(state(&table, id).await, None);
}
