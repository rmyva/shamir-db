//! RV-TX-088DE4B5 — vacuum reclaim I/O must be batched.
//!
//! `vacuum_key` used to issue two individual `remove_no_flag` round-trips
//! per reclaimed version (and looked the commit timestamp up twice on the
//! age-capped scan path). The fix batches the data+ts removals of a vacuum
//! pass into ONE `history.transact` and reuses the age-check lookup for the
//! ts-index prune.
//!
//! These tests count individual `remove_no_flag` calls vs `Remove` ops
//! delivered through `transact` on a counting double — deterministic, no
//! timing. On the unfixed code `remove_no_flag` is called directly and the
//! transact path never sees a `Remove`, so both assertions fail.

use bytes::Bytes;
use shamir_storage::error::{DbError, DbResult};
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::{KvOp, RecordKey, Store};
use shamir_tunables::store_defaults::MAINT_SCAN_BATCH;

use super::helpers::{count_history_entries, make_gate};
use super::test_stores::failing_store::FailingStore;
use crate::mvcc_store::MvccStore;
use crate::mvcc_store::Retention;
use crate::repo_tx_gate::RepoTxGate;
use crate::version_codec::encode_version_key;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

use futures::stream::{self, Stream, StreamExt};

/// Counts `remove_no_flag` calls, `Remove` ops and invocations of
/// `transact`, and ts-key `get` reads (ts-key shape: 9 bytes, first byte
/// `TS_TAG = 0x00` — the encoding `crate::mvcc_store::ts_key` produces).
struct IoCountingStore {
    inner: InMemoryStore,
    remove_no_flag_calls: AtomicUsize,
    transact_remove_ops: AtomicUsize,
    /// Largest number of Remove ops observed in one transact call.
    max_transact_remove_ops: AtomicUsize,
    /// Incremented once per `transact` invocation, regardless of op count.
    transact_calls: AtomicUsize,
    /// Incremented in `get` when the key is a 9-byte ts key (TS_TAG 0x00).
    ts_reads: AtomicUsize,
    /// Set ops on the floor key (`[0x00, b'F']`), across all `transact`s.
    transact_floor_sets: AtomicUsize,
    /// When armed, fail the `transact` right AFTER the first `Remove` op
    /// has been applied (sequential-backend prefix fault).
    fail_after_first_remove: AtomicBool,
    /// When armed, fail the `transact` on the floor `Set` itself, before
    /// any removal is applied.
    fail_on_floor_set: AtomicBool,
    removals_seen: Arc<AtomicUsize>,
    streamed_reclaim: Arc<AtomicBool>,
}

impl IoCountingStore {
    fn new() -> Self {
        Self {
            inner: InMemoryStore::new(),
            remove_no_flag_calls: AtomicUsize::new(0),
            transact_remove_ops: AtomicUsize::new(0),
            max_transact_remove_ops: AtomicUsize::new(0),
            transact_calls: AtomicUsize::new(0),
            ts_reads: AtomicUsize::new(0),
            transact_floor_sets: AtomicUsize::new(0),
            fail_after_first_remove: AtomicBool::new(false),
            fail_on_floor_set: AtomicBool::new(false),
            removals_seen: Arc::new(AtomicUsize::new(0)),
            streamed_reclaim: Arc::new(AtomicBool::new(false)),
        }
    }
}

#[async_trait::async_trait]
impl Store for IoCountingStore {
    async fn insert(&self, value: Bytes) -> DbResult<RecordKey> {
        self.inner.insert(value).await
    }
    async fn set(&self, key: RecordKey, value: Bytes) -> DbResult<bool> {
        self.inner.set(key, value).await
    }
    async fn get(&self, key: RecordKey) -> DbResult<Bytes> {
        // ts-key shape: [TS_TAG = 0x00][8 bytes version_be] = 9 bytes.
        if key.len() == 9 && key.as_ref()[0] == 0x00 {
            self.ts_reads.fetch_add(1, Ordering::SeqCst);
        }
        self.inner.get(key).await
    }
    async fn remove(&self, key: RecordKey) -> DbResult<bool> {
        self.inner.remove(key).await
    }
    async fn remove_no_flag(&self, key: RecordKey) -> DbResult<()> {
        self.remove_no_flag_calls.fetch_add(1, Ordering::SeqCst);
        self.inner.remove_no_flag(key).await
    }
    async fn transact(&self, ops: Vec<KvOp>) -> DbResult<()> {
        self.transact_calls.fetch_add(1, Ordering::SeqCst);
        let remove_ops = ops
            .iter()
            .filter(|op| matches!(op, KvOp::Remove(_)))
            .count();
        self.transact_remove_ops
            .fetch_add(remove_ops, Ordering::SeqCst);
        if remove_ops > 0 {
            self.removals_seen.fetch_add(remove_ops, Ordering::SeqCst);
        }
        self.max_transact_remove_ops
            .fetch_max(remove_ops, Ordering::SeqCst);
        let floor_sets = ops
            .iter()
            .filter(
                |op| matches!(op, KvOp::Set(k, _) if k.len() == 2 && k.as_ref() == [0x00, b'F']),
            )
            .count();
        self.transact_floor_sets
            .fetch_add(floor_sets, Ordering::SeqCst);
        // Without an armed fault, delegate whole — the batching assertions
        // measure one `transact` call, not per-op application.
        if !self.fail_after_first_remove.load(Ordering::SeqCst)
            && !self.fail_on_floor_set.load(Ordering::SeqCst)
        {
            return self.inner.transact(ops).await;
        }
        // Armed: apply op by op like the sequential `Store::transact`
        // default, injecting the fault at its seam.
        for op in ops {
            match op {
                KvOp::Set(key, value) => {
                    if key.len() == 2
                        && key.as_ref() == [0x00, b'F']
                        && self.fail_on_floor_set.load(Ordering::SeqCst)
                    {
                        return Err(DbError::Storage("injected floor fault".into()));
                    }
                    self.inner.set(key, value).await?;
                }
                KvOp::Remove(key) => {
                    self.inner.remove(key).await?;
                    if self.fail_after_first_remove.load(Ordering::SeqCst) {
                        return Err(DbError::Storage("injected removal fault".into()));
                    }
                }
            }
        }
        Ok(())
    }
    fn iter_stream(
        &self,
        batch_size: usize,
    ) -> Pin<Box<dyn Stream<Item = Result<Vec<(RecordKey, Bytes)>, DbError>> + Send>> {
        let inner = self.inner.iter_stream(batch_size);
        let removals_seen = Arc::clone(&self.removals_seen);
        let streamed_reclaim = Arc::clone(&self.streamed_reclaim);
        Box::pin(stream::unfold(
            (inner, removals_seen, streamed_reclaim),
            |(mut inner, removals_seen, streamed_reclaim)| async move {
                match inner.next().await {
                    Some(batch) => {
                        if removals_seen.load(Ordering::SeqCst) > 0 {
                            streamed_reclaim.store(true, Ordering::SeqCst);
                        }
                        Some((batch, (inner, removals_seen, streamed_reclaim)))
                    }
                    None => None,
                }
            },
        ))
    }
    fn scan_prefix_stream(
        &self,
        prefix: Bytes,
        batch_size: usize,
    ) -> Pin<Box<dyn Stream<Item = Result<Vec<(RecordKey, Bytes)>, DbError>> + Send>> {
        self.inner.scan_prefix_stream(prefix, batch_size)
    }
}

fn make_counting_mvcc(store: Arc<IoCountingStore>) -> MvccStore {
    MvccStore::new(store as Arc<dyn Store>, make_gate())
}

/// RV-TX-088DE4B5 — age-capped scan reclaim: the reclaimed version's data
/// key and ts key must be removed in ONE batched `transact` (2 Remove ops,
/// zero direct `remove_no_flag` calls).
#[tokio::test]
async fn rv_tx_088de4b5_age_scan_reclaim_batches_removals_into_one_transact() {
    let history = Arc::new(IoCountingStore::new());
    let mvcc = make_counting_mvcc(history.clone());
    mvcc.set_retention(Retention {
        max_age_secs: Some(60),
        max_count: None,
        min_count: None,
    })
    .unwrap();

    let key = RecordKey::from(Bytes::from_static(b"age_key"));
    mvcc.set_test_now(1);
    mvcc.set_versioned(key.clone(), Bytes::from_static(b"old"))
        .await
        .unwrap();

    mvcc.set_test_now(100_001);
    mvcc.set_versioned(key.clone(), Bytes::from_static(b"new1"))
        .await
        .unwrap();
    // Step-by-step derivation of `ts_reads` (each line is one counted
    // 9-byte ts-key `get`; the counting double counts them in `get`):
    //   w1 (t=1, v1): `vacuum_scan` ranks no old version (`old` is empty),
    //     no age check runs — 0 reads.
    //   w2 (t=100_001, v2): the age cap of v1 reads ts(v2) = 100_001 through
    //     `commit_time_of` -> `try_lookup_ts` (`pending_ts` is stamped only
    //     by the tx/WAL-replay paths and evicted for durable versions, so
    //     this is a store get). 100_001 >= cutoff 40_001, so v1 is kept by
    //     age and the run stops — nothing is doomed and `remove_versions`
    //     returns before reading anything. Total: 1.
    assert_eq!(
        history.ts_reads.load(Ordering::SeqCst),
        1,
        "w1 reads nothing; w2's only ts read is v1's age check of v2's \
         commit time (no reclaim work follows)"
    );
    // v1 is replaced here, so it is young; 100s later the next write takes it.
    mvcc.set_test_now(200_002);
    mvcc.set_versioned(key.clone(), Bytes::from_static(b"new2"))
        .await
        .unwrap();
    //   w3 (t=200_002, v3), oldest-first walk: v1's age check reads ts(v2)
    //     = 100_001 < cutoff 140_002, so v1 is doomed with `time: None`;
    //     then v2's age check reads ts(v3) = 200_002 >= cutoff, so v2 is
    //     kept and the run stops. Total so far: 1 + 2 = 3.
    //   The prune of v1 re-reads ts(v1) exactly once (`read_times` ->
    //     `get_many`, which the counting double sees as one ts-key `get`
    //     because it does not override `get_many`; v1's commit time has no
    //     shared rows, so no further read follows). Total: 4.
    // w2: 1 age check; w3: 2 age checks; prune of v1: 1 `read_times` ts read.
    assert_eq!(
        history.ts_reads.load(Ordering::SeqCst),
        4,
        "w2: one age-check ts read; w3: two age-check ts reads; the prune \
         of v1 re-reads ts(v1) via `read_times` -> `get_many`, whose \
         default loops `get` and is seen by the counting double"
    );

    // v1 gone, v2 (age-kept) + v3 (current).
    assert_eq!(count_history_entries(&mvcc).await, 2);
    assert_eq!(
        history.transact_calls.load(Ordering::SeqCst),
        4,
        "three writes + ONE batched reclaim transact"
    );
    assert_eq!(
        history.transact_floor_sets.load(Ordering::SeqCst),
        1,
        "the exact floor rides in the SAME reclaim transact as the removals"
    );
    assert_eq!(
        history.transact_remove_ops.load(Ordering::SeqCst),
        2,
        "the reclaimed version's data+ts keys must be removed via ONE batched \
         transact carrying 2 Remove ops"
    );
    assert_eq!(
        history.remove_no_flag_calls.load(Ordering::SeqCst),
        0,
        "vacuum must not issue individual remove_no_flag round-trips"
    );
}

/// RV-TX-088DE4B5 — CurrentOnly fast path: the previously-deferred anchor
/// version must be deleted via one batched transact (2 Remove ops), not two
/// individual `remove_no_flag` calls.
#[tokio::test]
async fn rv_tx_088de4b5_fast_path_deferred_anchor_removal_is_batched() {
    let history = Arc::new(IoCountingStore::new());
    let mvcc = make_counting_mvcc(history.clone());

    let key = RecordKey::from(Bytes::from_static(b"fast_key"));
    // w1: append-only, nothing to defer. w2: defers v1 as anchor.
    // w3: deletes the previously-deferred v1 (data + ts keys).
    for i in 1..=3u8 {
        mvcc.set_versioned(key.clone(), Bytes::from(format!("v{i}")))
            .await
            .unwrap();
    }

    // Current + deferred anchor survive.
    assert_eq!(count_history_entries(&mvcc).await, 2);

    // 3 write transacts + exactly ONE batched reclaim transact (a split
    // into two one-op transacts would make this 5).
    assert_eq!(
        history.transact_calls.load(Ordering::SeqCst),
        4,
        "3 writes + ONE batched deferred-anchor reclaim transact = 4"
    );
    assert_eq!(
        history.transact_floor_sets.load(Ordering::SeqCst),
        1,
        "the reserved block ceiling rides in the SAME reclaim transact, \
         not in its own write"
    );
    assert_eq!(
        history.ts_reads.load(Ordering::SeqCst),
        1,
        "the deferred anchor's commit ts must be read exactly once"
    );

    assert_eq!(
        history.transact_remove_ops.load(Ordering::SeqCst),
        2,
        "the deferred anchor's data+ts keys must be removed via ONE batched \
         transact carrying 2 Remove ops"
    );
    assert_eq!(
        history.remove_no_flag_calls.load(Ordering::SeqCst),
        0,
        "the fast path must not issue individual remove_no_flag round-trips"
    );
}

#[tokio::test]
async fn rv_tx_46cc0bd3_gc_reclaims_in_bounded_batches() {
    assert_reclaims_in_bounded_batches(true).await;
}

#[tokio::test]
async fn rv_tx_46cc0bd3_purge_reclaims_in_bounded_batches() {
    assert_reclaims_in_bounded_batches(false).await;
}

async fn assert_reclaims_in_bounded_batches(gc: bool) {
    let total = MAINT_SCAN_BATCH * 2 + 4;
    let history = Arc::new(IoCountingStore::new());
    let mvcc = MvccStore::new(history.clone() as Arc<dyn Store>, make_gate());
    mvcc.set_retention(Retention::keep_history()).unwrap();
    mvcc.set_test_now(1);

    let key = RecordKey::from(Bytes::from_static(b"bounded_batch_key"));
    for version in 1..=total {
        mvcc.set_versioned(key.clone(), Bytes::from(format!("v{version}")))
            .await
            .unwrap();
    }

    let deleted = if gc {
        mvcc.gc_below(total as u64).await.unwrap()
    } else {
        mvcc.purge_below_ts(2).await.unwrap()
    };
    assert_eq!(deleted, total - 2);
    assert!(matches!(
        history
            .get(encode_version_key(key.as_ref(), 1).into())
            .await,
        Err(DbError::NotFound(_))
    ));
    for version in [total - 1, total] {
        assert!(history
            .get(encode_version_key(key.as_ref(), version as u64).into())
            .await
            .is_ok());
    }
    assert_eq!(mvcc.ts_index_len(), 2);
    assert_eq!(
        history.transact_remove_ops.load(Ordering::SeqCst),
        2 * (total - 2)
    );
    let max_remove_ops = history.max_transact_remove_ops.load(Ordering::SeqCst);
    assert!(max_remove_ops > 0);
    assert!(max_remove_ops <= 2 * MAINT_SCAN_BATCH);
    assert_eq!(history.remove_no_flag_calls.load(Ordering::SeqCst), 0);
    assert!(
        history.streamed_reclaim.load(Ordering::SeqCst),
        "GC must continue streaming batches after removals begin"
    );
}

#[tokio::test]
async fn rv_tx_fb689ad7_vacuum_reports_scan_failure_and_retries() {
    let history = Arc::new(FailingStore::new());
    let gate = Arc::new(RepoTxGate::fresh());
    let mvcc = MvccStore::new(history.clone() as Arc<dyn Store>, gate);
    mvcc.set_retention(Retention::keep_history()).unwrap();

    let key = Bytes::from_static(b"key");
    for value in [b"v1".as_slice(), b"v2", b"v3"] {
        mvcc.set_versioned(RecordKey::from(key.clone()), Bytes::copy_from_slice(value))
            .await
            .unwrap();
    }
    let versions = [1, 2, 3];
    for version in versions {
        assert!(history
            .get(encode_version_key(&key, version).into())
            .await
            .is_ok());
    }
    assert_eq!(mvcc.ts_index_len(), 3);
    mvcc.set_retention(Retention {
        max_count: Some(1),
        max_age_secs: None,
        min_count: None,
    })
    .unwrap();

    history.fail_scan.store(true, Ordering::Relaxed);
    let error = mvcc.vacuum_key(&key, 0).await.unwrap_err();
    assert!(matches!(error, DbError::Storage(_)));
    for version in versions {
        assert!(history
            .get(encode_version_key(&key, version).into())
            .await
            .is_ok());
    }
    assert_eq!(mvcc.ts_index_len(), 3);

    mvcc.vacuum_key(&key, 0).await.unwrap();
    assert!(history
        .get(encode_version_key(&key, 1).into())
        .await
        .is_err());
    assert!(history
        .get(encode_version_key(&key, 2).into())
        .await
        .is_ok());
    assert!(history
        .get(encode_version_key(&key, 3).into())
        .await
        .is_ok());
    assert_eq!(mvcc.ts_index_len(), 2);
}

/// The reserved floor ceiling is written once per version block and rides
/// in the SAME transact as the reclaim: 1025 current-only overwrites
/// reserve the first block exactly once (floor reaches 1024, still
/// covered); the 1026th write pushes the floor to 1025 and opens the
/// second block with exactly one more Set. Total transacts stay
/// `2*N - 2` (each write, plus one reclaim transact from the third on).
#[tokio::test]
async fn floor_ceiling_sets_count_once_per_block_across_many_overwrites() {
    let history = Arc::new(IoCountingStore::new());
    let mvcc = make_counting_mvcc(history.clone());
    let key = RecordKey::from(Bytes::from_static(b"block_key"));

    for i in 1..=1025u32 {
        mvcc.set_versioned(key.clone(), Bytes::from(format!("v{i}")))
            .await
            .unwrap();
    }
    assert_eq!(
        history.transact_floor_sets.load(Ordering::SeqCst),
        1,
        "one block, one floor Set"
    );

    mvcc.set_versioned(key.clone(), Bytes::from_static(b"v1026"))
        .await
        .unwrap();
    assert_eq!(
        history.transact_floor_sets.load(Ordering::SeqCst),
        2,
        "crossing into the second block adds exactly one Set"
    );
    assert_eq!(
        history.transact_calls.load(Ordering::SeqCst),
        2 * 1026 - 2,
        "no transact exists just for the floor"
    );
}

/// A sequential backend may stop a batch at any prefix. The floor rides
/// FIRST, so a stop after the first removal leaves the bound on disk: the
/// reopened store refuses the incomplete read, while the orphaned ts key
/// is harmless. On the old floor-last ordering this test finds the version
/// gone with no floor on disk — an accepted incomplete read.
#[tokio::test]
async fn a_stop_after_the_first_removal_still_refuses_after_a_reopen() {
    let history = Arc::new(IoCountingStore::new());
    let mvcc = make_counting_mvcc(history.clone());
    mvcc.set_retention(Retention::keep_history()).unwrap();
    let key = RecordKey::from(Bytes::from_static(b"fault_key"));
    for i in 1..=3u8 {
        mvcc.set_versioned(key.clone(), Bytes::from(format!("v{i}")))
            .await
            .unwrap();
    }
    mvcc.set_retention(Retention {
        max_age_secs: None,
        max_count: Some(1),
        min_count: None,
    })
    .unwrap();
    history
        .fail_after_first_remove
        .store(true, Ordering::SeqCst);
    let error = mvcc.vacuum_key(key.as_ref(), 3).await.unwrap_err();
    assert!(matches!(error, DbError::Storage(_)));

    // Sequential prefix applied: the floor is durable, the version is
    // gone, its ts key is the orphan a prefix stop leaves behind.
    let floor_key: RecordKey = Bytes::from_static(&[0x00, b'F']).into();
    let floor = history.get(floor_key).await.unwrap();
    assert_eq!(
        u64::from_le_bytes(floor.as_ref().try_into().unwrap()),
        2,
        "the exact floor of the removal, applied FIRST"
    );
    assert!(matches!(
        history
            .get(encode_version_key(key.as_ref(), 1).into())
            .await,
        Err(DbError::NotFound(_))
    ));
    assert!(
        history
            .get(crate::mvcc_store::ts_key(1).into())
            .await
            .is_ok(),
        "the batch stopped after the removal, before the ts removal"
    );

    // Reopen: the incomplete read is refused; the kept version answers.
    let reopened = make_counting_mvcc(history.clone());
    assert!(matches!(
        reopened.pin_as_of(1).await,
        Err(DbError::AsOfBelowHistoryFloor { .. })
    ));
    assert!(reopened.pin_as_of(2).await.is_ok());
}

/// The mirror fault: the batch stops at the floor `Set` itself, before
/// any removal. Nothing was removed, so nothing may be refused — the
/// version stays and answers after a reopen.
#[tokio::test]
async fn a_stop_before_any_removal_keeps_the_version_readable() {
    let history = Arc::new(IoCountingStore::new());
    let mvcc = make_counting_mvcc(history.clone());
    mvcc.set_retention(Retention::keep_history()).unwrap();
    let key = RecordKey::from(Bytes::from_static(b"fault_key2"));
    for i in 1..=3u8 {
        mvcc.set_versioned(key.clone(), Bytes::from(format!("v{i}")))
            .await
            .unwrap();
    }
    mvcc.set_retention(Retention {
        max_age_secs: None,
        max_count: Some(1),
        min_count: None,
    })
    .unwrap();
    history.fail_on_floor_set.store(true, Ordering::SeqCst);
    assert!(matches!(
        mvcc.vacuum_key(key.as_ref(), 3).await,
        Err(DbError::Storage(_))
    ));

    // Nothing was applied: the version and its ts key are intact, no
    // floor was written.
    assert!(history
        .get(encode_version_key(key.as_ref(), 1).into())
        .await
        .is_ok());
    assert!(history
        .get(crate::mvcc_store::ts_key(1).into())
        .await
        .is_ok());
    let floor_key: RecordKey = Bytes::from_static(&[0x00, b'F']).into();
    assert!(matches!(
        history.get(floor_key).await,
        Err(DbError::NotFound(_))
    ));

    let reopened = make_counting_mvcc(history.clone());
    assert!(
        reopened.pin_as_of(1).await.is_ok(),
        "nothing was removed, so nothing is refused"
    );
}

/// Out-of-order writer completion (finding: reversed vacuum order) must
/// not lower the floor. Two writers complete backwards: the vacuum of the
/// older write runs after the vacuum of the newer one. The deferred anchor
/// only ever moves forward, so the stale vacuum defers nothing and the
/// version the newer writer deferred survives; the newer vacuum then
/// removes it with the correct successor, crossing the 1024 reservation
/// boundary in the same removal.
#[tokio::test]
async fn reversed_vacuum_completion_never_removes_a_newer_deferred_anchor() {
    let history = Arc::new(InMemoryStore::new());
    let gate = Arc::new(RepoTxGate::new(1022, 1));
    let mvcc = MvccStore::new(history.clone() as Arc<dyn Store>, gate);
    // Keep everything on write so the vacuums below are explicit calls.
    mvcc.set_retention(Retention::keep_history()).unwrap();
    let key = RecordKey::from(Bytes::from_static(b"ooo_key"));
    for value in [b"v1".as_slice(), b"v2", b"v3"] {
        mvcc.set_versioned(key.clone(), Bytes::copy_from_slice(value))
            .await
            .unwrap();
    }
    mvcc.set_retention(Retention::current_only()).unwrap();

    // The NEWER writer vacuums first: it defers v1024 as its anchor and
    // has nothing older of its own to remove.
    mvcc.vacuum_key(key.as_ref(), 1024).await.unwrap();
    // The OLDER writer's vacuum runs now: its stale anchor request must
    // not replace v1024, let alone remove it as "replaced by 1023".
    mvcc.vacuum_key(key.as_ref(), 1023).await.unwrap();
    // An equal replay of the newer writer's own anchor defers nothing.
    mvcc.vacuum_key(key.as_ref(), 1024).await.unwrap();

    // v1024 is still there and still answers.
    {
        let reopened = MvccStore::new(
            history.clone() as Arc<dyn Store>,
            Arc::new(RepoTxGate::new(1024, 1)),
        );
        assert_eq!(
            reopened.get_at(b"ooo_key", 1024).await.unwrap(),
            Some(Bytes::from_static(b"v2")),
            "the deferred v1024 survived the stale vacuum"
        );
    }

    // The newer writer's vacuum removes v1024 with successor 1025 — its
    // ceiling reservation (2048) crosses the 1024 boundary in this batch.
    mvcc.vacuum_key(key.as_ref(), 1025).await.unwrap();
    assert!(matches!(
        history
            .get(encode_version_key(key.as_ref(), 1024).into())
            .await,
        Err(DbError::NotFound(_))
    ));
    assert_eq!(
        mvcc.history_floor().await.unwrap(),
        1025,
        "the exact in-memory floor is the true successor"
    );

    // In-run, refusal is exact: only the removed version is refused.
    assert!(matches!(
        mvcc.pin_as_of(1024).await,
        Err(shamir_storage::error::DbError::AsOfBelowHistoryFloor { .. })
    ));
    for version in [1025, 2047, 2048] {
        assert!(
            mvcc.pin_as_of(version).await.is_ok(),
            "in-run, {version} is inside or above the block and accepted"
        );
    }

    // After a reopen the stored ceiling stands verbatim (2048): every
    // point below it is conservatively refused, the ceiling accepted.
    for seed in [1u64, 1025] {
        let reopened = MvccStore::new(
            history.clone() as Arc<dyn Store>,
            Arc::new(RepoTxGate::new(seed, seed + 1)),
        );
        assert_eq!(
            reopened.history_floor().await.unwrap(),
            2048,
            "recovered verbatim from storage"
        );
        assert!(matches!(
            reopened.pin_as_of(1024).await,
            Err(shamir_storage::error::DbError::AsOfBelowHistoryFloor { .. })
        ));
        for version in [1025, 2047] {
            assert!(matches!(
                reopened.pin_as_of(version).await,
                Err(shamir_storage::error::DbError::AsOfBelowHistoryFloor { .. })
            ));
        }
        assert!(reopened.pin_as_of(2048).await.is_ok());
    }
}

// ========================================================================
// Explicit purge across batches — a short batch stops the purge
// ========================================================================

/// Forwards to a shared backing and provides two deterministic rendezvous
/// points for the short-batch purge regression: `get_many` call #1 (the
/// purge's own first-batch scan, before its floor raise and filter) and
/// the FIRST `transact` carrying a floor `Set` (`[0x00, b'F']`) — which
/// lands strictly AFTER that batch's retain filter, on the fixed and the
/// unfixed code alike. Gated by `armed`, so fixture setup never trips a
/// rendezvous.
struct RendezvousStore {
    inner: Arc<InMemoryStore>,
    armed: std::sync::atomic::AtomicBool,
    get_many_calls: AtomicUsize,
    floor_transacts: AtomicUsize,
    entered_a: Arc<tokio::sync::Notify>,
    release_a: Arc<tokio::sync::Notify>,
    entered_b: Arc<tokio::sync::Notify>,
    release_b: Arc<tokio::sync::Notify>,
}

#[async_trait::async_trait]
impl Store for RendezvousStore {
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
    async fn get_many(&self, keys: Vec<RecordKey>) -> DbResult<Vec<Option<Bytes>>> {
        // Count only armed calls: the first armed call is the purge's own
        // first-batch scan.
        if self.armed.load(Ordering::SeqCst)
            && self.get_many_calls.fetch_add(1, Ordering::SeqCst) == 0
        {
            self.entered_a.notify_one();
            self.release_a.notified().await;
        }
        self.inner.get_many(keys).await
    }
    async fn transact(&self, ops: Vec<KvOp>) -> DbResult<()> {
        let is_floor_set = self.armed.load(Ordering::SeqCst)
            && ops.iter().any(
                |op| matches!(op, KvOp::Set(k, _) if k.len() == 2 && k.as_ref() == [0x00, b'F']),
            );
        if is_floor_set && self.floor_transacts.fetch_add(1, Ordering::SeqCst) == 0 {
            self.entered_b.notify_one();
            self.release_b.notified().await;
        }
        self.inner.transact(ops).await
    }
    fn iter_stream(
        &self,
        batch_size: usize,
    ) -> Pin<Box<dyn futures::Stream<Item = DbResult<Vec<(RecordKey, Bytes)>>> + Send>> {
        self.inner.iter_stream(batch_size)
    }
    fn scan_prefix_stream(
        &self,
        prefix: Bytes,
        batch_size: usize,
    ) -> Pin<Box<dyn futures::Stream<Item = DbResult<Vec<(RecordKey, Bytes)>>> + Send>> {
        self.inner.scan_prefix_stream(prefix, batch_size)
    }
}

/// A late historical read (pinned AFTER the purge read `min_alive`, via
/// `pin_as_of`, and held through the first batch's retain filter) makes
/// the first batch come back SHORT: remove_versions kept what the new
/// scan floor needs. The purge must stop there. Red without the repair:
/// the old code went on to the second and third batches once the pin was
/// released, keeping older versions and dropping later ones of the same
/// row — a hole in the row's timeline. Fixture evidence: `total - 2`
/// candidate entries over three 256-entry batches (`2 * MAINT_SCAN_BATCH
/// + 4` writes), and rendezvous B is reached on both the fixed and the
/// unfixed code because it sits AFTER the filter inside the first
/// floor-bearing `transact`.
#[tokio::test]
async fn a_short_batch_stops_the_purge_before_the_next_one() {
    let entered_a = Arc::new(tokio::sync::Notify::new());
    let release_a = Arc::new(tokio::sync::Notify::new());
    let entered_b = Arc::new(tokio::sync::Notify::new());
    let release_b = Arc::new(tokio::sync::Notify::new());
    let inner = Arc::new(InMemoryStore::new());
    let rendezvous = Arc::new(RendezvousStore {
        inner: Arc::clone(&inner),
        armed: std::sync::atomic::AtomicBool::new(false),
        get_many_calls: AtomicUsize::new(0),
        floor_transacts: AtomicUsize::new(0),
        entered_a: Arc::clone(&entered_a),
        release_a: Arc::clone(&release_a),
        entered_b: Arc::clone(&entered_b),
        release_b: Arc::clone(&release_b),
    });
    let mvcc = Arc::new(MvccStore::new(
        rendezvous.clone(),
        Arc::new(RepoTxGate::fresh()),
    ));
    mvcc.set_retention(Retention::keep_history()).unwrap();
    let key = RecordKey::from(Bytes::from_static(b"k"));
    // 2 * MAINT_SCAN_BATCH + 4 versions; keep-history writes perform no
    // history reads, so the armed rendezvous cannot trip during setup.
    let total = 2 * MAINT_SCAN_BATCH + 4;
    for step in 1..=total as u64 {
        mvcc.set_test_now(step * 1000);
        mvcc.set_versioned(key.clone(), Bytes::from(format!("v{step}")))
            .await
            .unwrap();
    }
    // Eligible candidates: everything but the current version and the
    // anchor (the newest version below the floor) = total - 2.
    let eligible = total - 2;
    assert!(
        eligible > MAINT_SCAN_BATCH,
        "the fixture spans more than one batch"
    );

    rendezvous
        .armed
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let caller = tokio::spawn({
        let mvcc = Arc::clone(&mvcc);
        async move { mvcc.purge_below_ts(1_000_000_000).await }
    });

    // Rendezvous A: the purge's first-batch scan, after `min_alive` and
    // before the batch's floor raise and filter. Pin a late historical
    // read (v10), held through the batch's retain filter.
    tokio::time::timeout(std::time::Duration::from_secs(5), entered_a.notified())
        .await
        .expect("the first batch scan reached its rendezvous (watchdog)");
    let pin = mvcc.pin_as_of(10).await.unwrap();
    release_a.notify_one();

    // Rendezvous B: the first floor-bearing `transact`, strictly after
    // the batch's retain filter — reached on both the fixed and the
    // unfixed code. Release the pin exactly once here, before the
    // transaction is allowed to finish.
    tokio::time::timeout(std::time::Duration::from_secs(5), entered_b.notified())
        .await
        .expect("the first floor transaction reached its rendezvous (watchdog)");
    drop(pin);
    release_b.notify_one();

    let removed = caller.await.unwrap().unwrap();

    // The repaired purge stopped after the short batch: exactly the
    // proven prefix v1..v9 went (9 of 256 given).
    assert_eq!(removed, 9, "the short batch stopped the purge");
    // Physical survivors on the bare backing: the removed prefix is gone,
    // EVERY later version is still there — no hole across batches.
    for version in 1..=total as u64 {
        match inner
            .get(encode_version_key(key.as_ref(), version).into())
            .await
        {
            Ok(_) => assert!(
                version >= 10,
                "version {version}: removed prefix must be gone"
            ),
            Err(DbError::NotFound(_)) => assert!(
                version < 10,
                "version {version}: kept survivors must be present"
            ),
            Err(error) => panic!("version {version}: {error}"),
        }
    }

    // Reopen over the bare backing with a gate seeded at the real
    // watermark: the timeline is the same contiguous run.
    drop(mvcc);
    let reopened = MvccStore::new(
        inner as Arc<dyn Store>,
        Arc::new(RepoTxGate::new(total as u64, (total + 1) as u64)),
    );
    let versions: Vec<u64> = reopened
        .history_of(b"k")
        .await
        .unwrap()
        .into_iter()
        .map(|entry| entry.version)
        .collect();
    assert_eq!(versions, (10..=total as u64).collect::<Vec<_>>());
}
