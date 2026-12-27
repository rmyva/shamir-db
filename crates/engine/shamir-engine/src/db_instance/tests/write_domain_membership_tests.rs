//! Table-membership mutations are gated by the repository write-admission domain.

use crate::db_instance::db_instance::DbInstance;
use crate::repo::{repo_token, BoxRepo, BoxRepoFactory, RepoConfig, RepoInstance, RepoWriteDomain};
use crate::table::TableConfig;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use bytes::Bytes;
use futures::Stream;
use shamir_storage::error::DbResult;
use shamir_storage::storage_in_memory::InMemoryRepo;
use shamir_storage::types::{KvOp, RecordKey, Repo, Store};
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;
use shamir_wal::{WalDurability, WalEntryV2, WalOpV2};

use crate::table::table_manager::table_token_for;

struct PausingTransactStore {
    inner: Arc<dyn Store>,
    entered: Arc<tokio::sync::Notify>,
    release: Arc<tokio::sync::Notify>,
    completed: Arc<tokio::sync::Notify>,
}

#[async_trait::async_trait]
impl Store for PausingTransactStore {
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
        self.entered.notify_one();
        self.release.notified().await;
        let result = self.inner.transact(ops).await;
        self.completed.notify_one();
        result
    }

    fn iter_stream(
        &self,
        batch_size: usize,
    ) -> Pin<Box<dyn Stream<Item = DbResult<Vec<(RecordKey, Bytes)>>> + Send>> {
        self.inner.iter_stream(batch_size)
    }

    fn scan_prefix_stream(
        &self,
        prefix: Bytes,
        batch_size: usize,
    ) -> Pin<Box<dyn Stream<Item = DbResult<Vec<(RecordKey, Bytes)>>> + Send>> {
        self.inner.scan_prefix_stream(prefix, batch_size)
    }
}

/// Which admitted registration API recreates the table.
#[derive(Clone, Copy)]
enum Recreation {
    /// `DbInstance::create_table`.
    Checked,
    /// `RepoInstance::add_table_admitted` under a hand-held permit.
    Admitted,
    /// `RepoInstance::add_table_prepared_admitted`.
    PreparedAdmitted,
}

/// The paused-publication regression, for EVERY recreation API: the old
/// registration is ID-less and its detached metadata worker still holds a
/// paused marker-5 publication. Recreation must hand the fresh incarnation
/// a NEW store identity, whose own marker is independent; the old worker
/// still publishes 5 into the retained legacy history after the caller was
/// cancelled. Red on any path that reattaches the legacy history.
#[tokio::test(flavor = "current_thread")]
async fn recreated_idless_table_does_not_reuse_history_with_a_live_old_worker_checked() {
    recreated_table_ignores_stale_history_with_a_live_old_worker(Recreation::Checked).await;
}

#[tokio::test(flavor = "current_thread")]
async fn recreated_idless_table_does_not_reuse_history_with_a_live_old_worker_admitted() {
    recreated_table_ignores_stale_history_with_a_live_old_worker(Recreation::Admitted).await;
}

#[tokio::test(flavor = "current_thread")]
async fn recreated_idless_table_does_not_reuse_history_with_a_live_old_worker_prepared() {
    recreated_table_ignores_stale_history_with_a_live_old_worker(Recreation::PreparedAdmitted)
        .await;
}

async fn recreated_table_ignores_stale_history_with_a_live_old_worker(way: Recreation) {
    let db = db_with_repo().await;
    db.create_table("r", "t").await.unwrap();
    let old_table = db.get_table("r", "t").await.unwrap();
    let old_mvcc = old_table.mvcc_store().unwrap();
    let old_history = Arc::clone(old_mvcc.history_store());
    let repo = db.get_repo("r").unwrap();
    let gate = repo.tx_gate().await.unwrap();
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let completed = Arc::new(tokio::sync::Notify::new());
    let pausing: Arc<dyn Store> = Arc::new(PausingTransactStore {
        inner: old_history.clone(),
        entered: Arc::clone(&entered),
        release: Arc::clone(&release),
        completed: Arc::clone(&completed),
    });
    let old_worker_mvcc = Arc::new(shamir_tx::MvccStore::new(pausing, gate));
    let caller = tokio::spawn({
        let mvcc = Arc::clone(&old_worker_mvcc);
        async move { mvcc.record_purge_through(5).await }
    });
    entered.notified().await;
    caller.abort();
    assert!(caller.await.unwrap_err().is_cancelled());
    // The first registration is ID-less; its worker owns the detached
    // MvccStore, which we drop to prove the publication outlives it.
    assert!(repo.table_config("t").unwrap().store_id.is_none());
    drop(old_worker_mvcc);
    drop(old_mvcc);
    drop(old_table);

    let old_names = repo.mapped_table_store_names("t").unwrap();
    assert!(db.drop_table("r", "t").await.unwrap());

    match way {
        Recreation::Checked => db.create_table("r", "t").await.unwrap(),
        Recreation::Admitted => {
            let permit = repo.write_domain().admit().await.unwrap();
            repo.add_table_admitted(TableConfig::new("t"), &permit)
                .await
                .unwrap();
            drop(permit);
        }
        Recreation::PreparedAdmitted => {
            let permit = repo.write_domain().admit().await.unwrap();
            repo.add_table_prepared_admitted(TableConfig::new("t"), &permit, |table| async move {
                let _ = table;
                Ok(())
            })
            .await
            .unwrap();
            drop(permit);
        }
    }

    let new_names = repo.mapped_table_store_names("t").unwrap();
    assert_ne!(
        old_names.2, new_names.2,
        "the stale history gets a fresh ID"
    );
    // The admission permit is gone before any normal lookup.
    let new_table = db.get_table("r", "t").await.unwrap();
    let new_mvcc = new_table.mvcc_store().unwrap();
    assert_eq!(new_mvcc.purge_through().await.unwrap(), 0);
    new_mvcc.record_purge_through(9).await.unwrap();

    release.notify_one();
    completed.notified().await;
    let legacy_marker = old_history
        .get(Bytes::from_static(&[0x00, b'P']).into())
        .await
        .unwrap();
    assert_eq!(
        u64::from_le_bytes(legacy_marker.as_ref().try_into().unwrap()),
        5,
        "the detached worker still published its marker"
    );
    assert_eq!(new_mvcc.purge_through().await.unwrap(), 9);
    let raw_marker = new_mvcc
        .history_store()
        .get(Bytes::from_static(&[0x00, b'P']).into())
        .await
        .unwrap();
    assert_eq!(
        u64::from_le_bytes(raw_marker.as_ref().try_into().unwrap()),
        9,
        "the new backing carries its own marker, not just the cache"
    );
    assert!(new_mvcc.history_of(b"t").await.unwrap().is_empty());

    // Reopening the live registration retains its new store ID.
    let retained_names = repo.mapped_table_store_names("t").unwrap();
    db.create_table("r", "t").await.unwrap();
    assert_eq!(repo.mapped_table_store_names("t").unwrap(), retained_names);
}

/// Control — the closest existing catalog-load path: a STARTUP constructor
/// over a backing whose legacy history already carries a purge marker
/// reads it as-is, with no identity rewrite and no re-registered ID.
#[tokio::test(flavor = "current_thread")]
async fn startup_catalogued_load_reads_retained_history_without_identity_rewrite() {
    let backing = Arc::new(InMemoryRepo::new());
    let history = backing.store_get("__history__t").await.unwrap();
    history
        .transact(vec![KvOp::Set(
            Bytes::from_static(&[0x00, b'P']).into(),
            Bytes::copy_from_slice(&7u64.to_le_bytes()),
        )])
        .await
        .unwrap();
    let repo = RepoInstance::new(
        "legacy".into(),
        BoxRepo::InMemory(backing),
        vec![TableConfig::new("t")],
    );
    let table = repo.get_table("t").await.unwrap();
    let mvcc = table.mvcc_store().unwrap();
    assert_eq!(mvcc.purge_through().await.unwrap(), 7, "retained history");
    assert!(
        repo.table_config("t").unwrap().store_id.is_none(),
        "a legacy catalogued load keeps its identity"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn recovery_waits_for_write_domain_before_replaying_wal() {
    let repo = RepoInstance::new(
        "test".into(),
        BoxRepo::InMemory(Arc::new(InMemoryRepo::new())),
        vec![TableConfig::new("t")],
    );
    let table = repo.get_table("t").await.unwrap();
    let wal = repo.repo_wal().await.unwrap();
    let info = repo.tx_info_store().await.unwrap();
    crate::meta::recovery_marker::save_last_committed(&info, 0)
        .await
        .unwrap();

    let mut rid_bytes = [0u8; 16];
    rid_bytes[15] = 73;
    let rid = RecordId(rid_bytes);
    let entry = WalEntryV2::new(
        wal.fresh_txn_id(),
        repo_token(repo.name()),
        vec![WalOpV2::Put {
            table_id_interned: table_token_for("t"),
            rid,
            body: InnerValue::Str("recovery-proof".into()).to_bytes().unwrap(),
        }],
    )
    .with_commit_version(7);
    wal.begin_grouped(&entry, WalDurability::Buffered)
        .await
        .unwrap();
    let inflight_before = wal.recover().await.unwrap();
    assert_eq!(inflight_before.len(), 1);

    let marker_key = shamir_storage::types::RecordKey::from_slice(
        crate::meta::MetaKey::LastCommittedVersion
            .as_record_id()
            .to_bytes()
            .as_ref(),
    );
    let marker_before = info
        .get(marker_key.clone())
        .await
        .expect("persisted recovery marker");
    let hold = repo.write_domain().admit().await.unwrap();
    let mut recovery = Box::pin(repo.recover_v2_inflight());
    let waker = futures::task::noop_waker_ref();
    let mut cx = Context::from_waker(waker);
    assert!(matches!(recovery.as_mut().poll(&mut cx), Poll::Pending));
    assert!(table.get(rid).await.is_err());
    assert_eq!(info.get(marker_key.clone()).await.unwrap(), marker_before);
    assert_eq!(wal.recover().await.unwrap(), inflight_before);

    drop(hold);
    assert_eq!(recovery.await.unwrap(), 1);
    assert_eq!(
        crate::meta::recovery_marker::load_last_committed(&info)
            .await
            .unwrap(),
        Some(7)
    );
    assert_eq!(wal.recover().await.unwrap(), inflight_before);
    assert!(matches!(table.get(rid).await.unwrap(), InnerValue::Str(s) if s == "recovery-proof"));
    assert_eq!(repo.recover_v2_inflight().await.unwrap(), 1);
    assert_eq!(wal.recover().await.unwrap(), inflight_before);
}

fn assert_pending<F: Future>(mut future: std::pin::Pin<&mut F>) {
    let waker = futures::task::noop_waker_ref();
    let mut context = Context::from_waker(waker);
    assert!(
        matches!(future.as_mut().poll(&mut context), Poll::Pending),
        "mutation completed while admission was blocked"
    );
}

async fn db_with_repo() -> DbInstance {
    let config =
        RepoConfig::new("r", BoxRepoFactory::in_memory()).add_table(TableConfig::new("seeded"));
    DbInstance::with_repos(vec![config]).await.unwrap()
}

#[tokio::test(flavor = "current_thread")]
async fn create_table_blocked_while_permit_held() {
    let db = db_with_repo().await;
    let repo = db.get_repo("r").unwrap();
    let permit = repo.write_domain().admit().await.unwrap();
    let mut mutation = Box::pin(db.create_table("r", "t2"));
    assert_pending(mutation.as_mut());
    assert!(!db.has_table("r", "t2"));
    assert!(!repo.has_table("t2"));
    drop(permit);
    mutation.await.unwrap();
    assert!(db.has_table("r", "t2"));
    assert!(repo.has_table("t2"));
}

#[tokio::test(flavor = "current_thread")]
async fn drop_table_blocked_while_permit_held() {
    let db = db_with_repo().await;
    db.create_table("r", "t2").await.unwrap();
    let repo = db.get_repo("r").unwrap();
    let permit = repo.write_domain().admit().await.unwrap();
    let mut mutation = Box::pin(db.drop_table("r", "t2"));
    assert_pending(mutation.as_mut());
    assert!(db.has_table("r", "t2"));
    drop(permit);
    assert!(mutation.await.unwrap());
    assert!(!db.has_table("r", "t2"));
}

#[tokio::test(flavor = "current_thread")]
async fn membership_rejected_while_reservation_outstanding() {
    let db = db_with_repo().await;
    let repo = db.get_repo("r").unwrap();
    let reservation = repo
        .write_domain()
        .try_place_reservation()
        .expect("reservation slot free");
    let err = db.create_table("r", "t2").await.unwrap_err();
    match &err {
        shamir_storage::error::DbError::Internal(msg) => assert!(
            msg.contains("reservation"),
            "expected Reserved rejection, got: {msg}"
        ),
        other => panic!("expected Internal(Reserved), got: {other:?}"),
    }
    assert!(!db.has_table("r", "t2"));
    drop(reservation);
    db.create_table("r", "t2").await.unwrap();
    assert!(db.has_table("r", "t2"));
}

#[tokio::test]
async fn admit_pair_orders_and_rejects_same() {
    let a = RepoWriteDomain::new("a");
    let b = RepoWriteDomain::new("b");
    let (pa, pb) = RepoWriteDomain::admit_pair(&a, &b).await.unwrap();
    assert_eq!(pa.domain_token(), a.token());
    assert_eq!(pb.domain_token(), b.token());
    drop((pa, pb));
    let (pb, pa) = RepoWriteDomain::admit_pair(&b, &a).await.unwrap();
    assert_eq!(pb.domain_token(), b.token());
    assert_eq!(pa.domain_token(), a.token());
    drop((pb, pa));
    assert!(
        matches!(RepoWriteDomain::admit_pair(&a, &a).await, Err(crate::repo::RepoWriteError::SameRepository { repo }) if repo == "a")
    );

    let hold_a = a.admit().await.unwrap();
    let hold_b = b.admit().await.unwrap();
    let (a1, b1, a2, b2) = (
        std::sync::Arc::clone(&a),
        std::sync::Arc::clone(&b),
        std::sync::Arc::clone(&a),
        std::sync::Arc::clone(&b),
    );
    let mut t1 = Box::pin(async move {
        let (pa, pb) = RepoWriteDomain::admit_pair(&a1, &b1).await.unwrap();
        assert_eq!(pa.domain_token(), a1.token());
        assert_eq!(pb.domain_token(), b1.token());
        drop((pa, pb));
    });
    let mut t2 = Box::pin(async move {
        let (pb, pa) = RepoWriteDomain::admit_pair(&b2, &a2).await.unwrap();
        assert_eq!(pb.domain_token(), b2.token());
        assert_eq!(pa.domain_token(), a2.token());
        drop((pb, pa));
    });
    assert_pending(t1.as_mut());
    assert_pending(t2.as_mut());
    drop((hold_a, hold_b));
    t1.await;
    t2.await;
}
