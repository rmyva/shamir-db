use std::sync::Arc;

use bytes::Bytes;
use futures::StreamExt;
use shamir_storage::error::DbError;
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::storage_membuffer::{MemBufferConfig, MemBufferStore};
use shamir_storage::types::{RecordKey, Store};

use crate::mvcc_store::tests::gc::test_stores::pausable_store::PausableStore;
use crate::mvcc_store::{MvccStore, Retention};
use crate::repo_tx_gate::{RepoTxGate, SnapshotGuard};

async fn write(mvcc: &MvccStore, value: &'static str) -> u64 {
    mvcc.set_versioned(
        RecordKey::from_slice(b"k"),
        Bytes::from_static(value.as_bytes()),
    )
    .await
    .unwrap()
}

fn keep(max_count: Option<u64>, max_age_secs: Option<u64>) -> Retention {
    Retention {
        max_age_secs,
        max_count,
        min_count: None,
    }
}

fn store_over(history: Arc<dyn Store>, max_count: u64) -> (Arc<RepoTxGate>, MvccStore) {
    let gate = Arc::new(RepoTxGate::fresh());
    let mvcc = MvccStore::new(history, Arc::clone(&gate));
    mvcc.set_retention(keep(Some(max_count), None)).unwrap();
    (gate, mvcc)
}

/// Old code counted the current version too and kept no old one here.
#[tokio::test]
async fn max_count_counts_old_versions_only() {
    let (_, mvcc) = store_over(Arc::new(InMemoryStore::new()), 1);
    write(&mvcc, "v1").await;
    write(&mvcc, "v2").await;
    assert_eq!(mvcc.history_of(b"k").await.unwrap().len(), 2);
    write(&mvcc, "v3").await;
    assert_eq!(mvcc.history_of(b"k").await.unwrap().len(), 2);
}

/// Old code served a missing row below the removed versions. The floor is
/// stored, so a new instance over the same data refuses too.
#[tokio::test]
async fn a_read_below_the_floor_is_refused_also_after_a_restart() {
    let history: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let (_, mvcc) = store_over(Arc::clone(&history), 1);
    let v1 = write(&mvcc, "v1").await;
    assert_eq!(mvcc.history_floor().await.unwrap(), 0);
    let v2 = write(&mvcc, "v2").await;
    write(&mvcc, "v3").await;

    let reopened = store_over(history, 1).1;
    for store in [&mvcc, &reopened] {
        assert_eq!(store.history_floor().await.unwrap(), v2);
        assert!(matches!(
            store.pin_as_of(v1).await,
            Err(DbError::AsOfBelowHistoryFloor { requested, floor })
                if requested == v1 && floor == v2
        ));
        assert!(
            store.pin_as_of(v2).await.is_ok(),
            "the floor itself is kept"
        );
    }
}

#[tokio::test]
async fn a_snapshot_version_below_the_floor_is_not_refused() {
    let (gate, mvcc) = store_over(Arc::new(InMemoryStore::new()), 1);
    let v1 = write(&mvcc, "v1").await;
    write(&mvcc, "v2").await;
    write(&mvcc, "v3").await;

    let snapshot = gate.open_snapshot_at(v1).await;
    assert!(mvcc.pin_as_of(v1).await.is_ok());
    drop(snapshot);
    assert!(mvcc.pin_as_of(v1).await.is_err());
}

/// Old code removed the version a pinned read had chosen.
#[tokio::test]
async fn a_pinned_read_keeps_its_version() {
    let (_, mvcc) = store_over(Arc::new(InMemoryStore::new()), 1);
    let v1 = write(&mvcc, "v1").await;
    let pin = mvcc.pin_as_of(v1).await.unwrap();
    write(&mvcc, "v2").await;
    write(&mvcc, "v3").await;
    assert_eq!(
        mvcc.get_at(b"k", v1).await.unwrap(),
        Some(Bytes::from_static(b"v1"))
    );
    drop(pin);
}

/// Old code measured the age from the write of the version, so a value replaced
/// a moment ago went at once.
#[tokio::test]
async fn age_counts_from_the_replacement() {
    let (_, mvcc) = store_over(Arc::new(InMemoryStore::new()), 0);
    mvcc.set_retention(keep(None, Some(60))).unwrap();
    mvcc.set_test_now(1);
    write(&mvcc, "v1").await;
    mvcc.set_test_now(100_000);
    write(&mvcc, "v2").await;
    write(&mvcc, "v3").await;
    assert_eq!(mvcc.history_of(b"k").await.unwrap().len(), 3);
    assert_eq!(
        mvcc.purge_below_ts(100_000).await.unwrap(),
        0,
        "at the limit"
    );
    assert_eq!(mvcc.purge_below_ts(100_001).await.unwrap(), 1, "one above");
}

/// The value stored under the floor key `b"\x00F"`: what a restart would
/// recover, before any in-memory clamp.
async fn persisted_floor(history: &Arc<dyn Store>) -> Option<u64> {
    let key: RecordKey = Bytes::from_static(&[0x00, b'F']).into();
    let value = match history.get(key).await {
        Ok(value) => value,
        Err(DbError::NotFound(_)) => return None,
        Err(error) => panic!("floor read failed: {error}"),
    };
    value.first_chunk::<8>().copied().map(u64::from_le_bytes)
}

/// Old code wrote the floor on every removal, so a current-only table paid
/// an extra durable write per ordinary write. Now the first removal of a
/// block reserves the whole block at once, and overwrites inside the
/// block write nothing: the same `b"\x00F"` value stays on disk while the
/// exact floor in memory advances.
#[tokio::test]
async fn current_only_reserves_the_floor_block_once() {
    let history: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let (_, mvcc) = store_over(Arc::clone(&history), 0);
    write(&mvcc, "v1").await;
    assert!(
        persisted_floor(&history).await.is_none(),
        "no removal, no floor write"
    );
    write(&mvcc, "v2").await;
    write(&mvcc, "v3").await;
    // v1 is removed, replaced by v2: the first block is reserved.
    assert_eq!(persisted_floor(&history).await, Some(1024));
    assert_eq!(mvcc.history_floor().await.unwrap(), 2);
    for value in ["v4", "v5", "v6", "v7", "v8"] {
        write(&mvcc, value).await;
    }
    assert_eq!(mvcc.history_floor().await.unwrap(), 7);
    assert_eq!(
        persisted_floor(&history).await,
        Some(1024),
        "overwrites inside the block write nothing"
    );

    // The reservation survives a restart: what is gone stays refused, and
    // the reservation itself keeps refusing up to the block boundary —
    // the stored ceiling is recovered verbatim, never lowered to whatever
    // keys happen to survive.
    let reopened = store_over(Arc::clone(&history), 0).1;
    assert!(matches!(
        reopened.pin_as_of(1).await,
        Err(DbError::AsOfBelowHistoryFloor { .. })
    ));
    assert!(
        matches!(
            reopened.pin_as_of(8).await,
            Err(DbError::AsOfBelowHistoryFloor { .. })
        ),
        "below the recovered ceiling is refused, even though v8 itself exists"
    );
    assert!(
        reopened.pin_as_of(1024).await.is_ok(),
        "the reserved ceiling itself is accepted"
    );
}

/// A deleted row whose value AND tombstone are reclaimed must still be
/// refused after a restart, with a fresh gate and with a stale positive
/// one: the floor is recovered verbatim, never lowered to the keys that
/// survive (with `keep_a`, only the older row `a` survives — the old
/// recovery clamped to it and accepted the read of `b`'s insertion).
#[tokio::test]
async fn a_reclaimed_tombstone_stays_refused_after_a_restart() {
    for keep_a in [false, true] {
        let history: Arc<dyn Store> = Arc::new(InMemoryStore::new());
        let (_, mvcc) = store_over(Arc::clone(&history), 0);
        if keep_a {
            mvcc.set_versioned(RecordKey::from_slice(b"a"), Bytes::from_static(b"A"))
                .await
                .unwrap();
        }
        let b = RecordKey::from_slice(b"b");
        let inserted = mvcc
            .set_versioned(b.clone(), Bytes::from_static(b"B"))
            .await
            .unwrap();
        mvcc.delete_versioned(b.clone()).await.unwrap();
        let removed = mvcc.vacuum_superseded(b.clone()).await.unwrap();
        assert!(removed >= 2, "value and tombstone both go");
        assert!(
            mvcc.history_of(b"b").await.unwrap().is_empty(),
            "keep_a={keep_a}: nothing of b remains"
        );
        assert_eq!(
            mvcc.history_of(b"a").await.unwrap().is_empty(),
            !keep_a,
            "keep_a={keep_a}: only a's presence varies"
        );

        let fresh = store_over(Arc::clone(&history), 0).1;
        assert!(
            matches!(
                fresh.pin_as_of(inserted).await,
                Err(DbError::AsOfBelowHistoryFloor { .. })
            ),
            "keep_a={keep_a}: fresh gate refuses b's insertion"
        );
        // A gate seeded with a positive counter proves nothing about this
        // log's history.
        let stale_gate = Arc::new(RepoTxGate::new(inserted, inserted + 1));
        let stale = MvccStore::new(Arc::clone(&history), stale_gate);
        assert!(
            matches!(
                stale.pin_as_of(inserted).await,
                Err(DbError::AsOfBelowHistoryFloor { .. })
            ),
            "keep_a={keep_a}: stale gate refuses b's insertion"
        );
    }
}

/// The purge-through marker (#2628) is durable and monotone: a restart
/// keeps it, and a lower or replayed purge cannot step it back.
#[tokio::test]
async fn purge_through_marker_is_monotone_across_a_restart() {
    let history: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let (_, mvcc) = store_over(Arc::clone(&history), 0);
    mvcc.record_purge_through(9).await.unwrap();

    let reopened = store_over(Arc::clone(&history), 0).1;
    assert_eq!(reopened.purge_through().await.unwrap(), 9);
    reopened.record_purge_through(4).await.unwrap();
    assert_eq!(
        reopened.purge_through().await.unwrap(),
        9,
        "a lower marker does not step back"
    );

    let fresh = store_over(Arc::new(InMemoryStore::new()), 0).1;
    assert_eq!(fresh.purge_through().await.unwrap(), 0, "never purged");
}

fn xorshift(seed: &mut u64) -> u64 {
    let mut x = *seed;
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    *seed = x;
    x
}

fn snapshot_at(model: &[Timeline], key: usize, at: u64) -> Option<Bytes> {
    model[key]
        .iter()
        .rev()
        .find(|(version, _)| *version <= at)
        .and_then(|(_, value)| value.clone())
}

/// Deterministic random model (seeded xorshift, no wall clock): writes and
/// deletes over a few keys while the test clock moves forward. The
/// per-key [`Timeline`] snapshots are the oracle. The latest version is
/// pinned and the guard is held through the next writes, then re-read
/// against the oracle before it is replaced; sampled historical reads
/// (newest first, so acceptance then refusal both occur) must either
/// match the oracle exactly or be refused below the floor by type. Both
/// paths must actually occur, or the model proves nothing.
type Timeline = Vec<(u64, Option<Bytes>)>;

#[tokio::test]
async fn a_deterministic_write_and_delete_model_matches_the_reads() {
    const KEYS: [&str; 3] = ["m0", "m1", "m2"];
    let key_bytes: Vec<Bytes> = KEYS
        .iter()
        .map(|key| Bytes::from_static(key.as_bytes()))
        .collect();
    let history: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let (_, mvcc) = store_over(Arc::clone(&history), 0);
    let mut model: Vec<Timeline> = vec![Vec::new(); KEYS.len()];
    let mut seed = 0x9E37_79B9_7F4A_7C15u64;
    let mut held: Option<(u64, SnapshotGuard)> = None;
    let (mut accepted, mut refused) = (0u32, 0u32);

    for step in 1..=240u64 {
        mvcc.set_test_now(step * 1000);
        let random = xorshift(&mut seed);
        let key = (random % KEYS.len() as u64) as usize;
        let deleted = (random >> 8).is_multiple_of(4);
        let record = RecordKey::from_slice(KEYS[key].as_bytes());
        let value = Bytes::from(format!("v{step}"));
        let version = if deleted {
            mvcc.delete_versioned(record).await.unwrap()
        } else {
            mvcc.set_versioned(record, value.clone()).await.unwrap()
        };
        model[key].push((version, (!deleted).then_some(value)));

        if step.is_multiple_of(24) {
            // The held pin survived the writes since it was taken: its
            // version still reads exactly what the oracle says.
            if let Some((at, _)) = &held {
                let expected: Vec<Option<Bytes>> = (0..KEYS.len())
                    .map(|k| snapshot_at(&model, k, *at))
                    .collect();
                assert_eq!(
                    mvcc.get_at_many(&key_bytes, *at).await.unwrap(),
                    expected,
                    "re-read of the held pin {at} at step {step}"
                );
            }
            // Pin the latest and hold the guard through the next writes.
            let pin = mvcc.pin_as_of(version).await.unwrap();
            let expected: Vec<Option<Bytes>> = (0..KEYS.len())
                .map(|k| snapshot_at(&model, k, version))
                .collect();
            assert_eq!(
                mvcc.get_at_many(&key_bytes, version).await.unwrap(),
                expected,
                "pin of the latest at step {step}"
            );
            held = Some((version, pin));
            // Sampled historical pins, newest first: the first samples are
            // accepted, later ones fall below the floor and are refused.
            for sample in (1..=version).rev().step_by(17) {
                match mvcc.pin_as_of(sample).await {
                    Ok(_pin) => {
                        let expected: Vec<Option<Bytes>> = (0..KEYS.len())
                            .map(|k| snapshot_at(&model, k, sample))
                            .collect();
                        assert_eq!(
                            mvcc.get_at_many(&key_bytes, sample).await.unwrap(),
                            expected,
                            "accepted pin of {sample} at step {step}"
                        );
                        accepted += 1;
                    }
                    Err(DbError::AsOfBelowHistoryFloor { requested, floor }) => {
                        assert_eq!(requested, sample);
                        assert!(sample < floor, "refusal below the floor");
                        refused += 1;
                    }
                    Err(error) => panic!("unexpected error: {error}"),
                }
            }
        }
    }
    assert!(accepted > 0, "the model must accept some historical pins");
    assert!(refused > 0, "the model must refuse some historical pins");

    // Make every key live so the streaming comparison sees all of them.
    drop(held);
    let mut latest = 0u64;
    for (key, key_name) in KEYS.iter().enumerate() {
        let value = Bytes::from(format!("final-{key}"));
        latest = mvcc
            .set_versioned(RecordKey::from_slice(key_name.as_bytes()), value.clone())
            .await
            .unwrap();
        model[key].push((latest, Some(value)));
    }
    let mut latest_after_writes = latest;

    // Open a snapshot stream at `latest`, consume one batch, then keep
    // writing against all keys (3 seeded cycles, so old versions are
    // actually reclaimed) while the stream stays open: the drained
    // stream must still be exactly the oracle at open.
    let expected_at_open: Vec<(Bytes, Bytes)> = (0..KEYS.len())
        .filter_map(|k| snapshot_at(&model, k, latest).map(|value| (key_bytes[k].clone(), value)))
        .collect();
    {
        let stream = mvcc.snapshot_stream(1, latest);
        futures::pin_mut!(stream);
        let opened: Vec<(Bytes, Bytes)> = stream.next().await.unwrap().unwrap();
        assert_eq!(opened.len(), 1, "one key per batch at batch size 1");
        assert_eq!(&opened, &expected_at_open[..1], "first batch matches");
        let mut seed_end = seed ^ 0xABCD_1234u64;
        for (i, key_name) in KEYS.iter().cycle().take(9).enumerate() {
            mvcc.set_test_now(300_000 + i as u64 * 1000);
            let key = i % KEYS.len();
            let random = xorshift(&mut seed_end);
            let delete = (random >> 5).is_multiple_of(5);
            let record = RecordKey::from_slice(key_name.as_bytes());
            let value = Bytes::from(format!("post-{i}"));
            let version = if delete {
                mvcc.delete_versioned(record).await.unwrap()
            } else {
                mvcc.set_versioned(record, value.clone()).await.unwrap()
            };
            model[key].push((version, (!delete).then_some(value)));
            latest_after_writes = version;
        }
        let mut drained = opened;
        while let Some(batch) = stream.next().await {
            drained.extend(batch.unwrap());
        }
        assert_eq!(
            drained, expected_at_open,
            "stream pinned at its open version"
        );
    }
    drop(mvcc);

    // Restart over the same history with a gate seeded at the actual
    // latest version (a positive counter proves nothing about this log's
    // history): old
    // points stay refused, and the current stream matches the final
    // oracle. `pin_as_of` is NOT called on the latest version: recovery
    // conservatively refuses anything below the stored ceiling, and the
    // streams below carry the answer instead.
    let reopened = MvccStore::new(
        Arc::clone(&history),
        Arc::new(RepoTxGate::new(latest_after_writes, 1)),
    );
    assert!(matches!(
        reopened.pin_as_of(1).await,
        Err(DbError::AsOfBelowHistoryFloor { .. })
    ));
    let expected_final: Vec<(Bytes, Bytes)> = (0..KEYS.len())
        .filter_map(|k| {
            snapshot_at(&model, k, latest_after_writes).map(|value| (key_bytes[k].clone(), value))
        })
        .collect();
    let stream = reopened.current_stream(1);
    futures::pin_mut!(stream);
    let mut actual: Vec<(Bytes, Bytes)> = Vec::new();
    while let Some(batch) = stream.next().await {
        let batch = batch.unwrap();
        assert_eq!(batch.len(), 1, "one key per batch at batch size 1");
        actual.extend(batch);
    }
    assert_eq!(actual, expected_final, "current stream after the restart");
}

/// A `MemBufferStore` wrapper drops its dirty `set` writes on `Drop` (only
/// `transact` reaches the backing store), so a purge marker published with
/// `set` dies with the process while the reclaimed versions do not: the
/// reopened table would let subscribers replay the purged rows' events.
/// This regression builds the wrapper under a throwaway current-thread
/// runtime and drops that runtime before any work, so the wrapper's flusher
/// is never polled — a deterministic "killed process". The marker must
/// still cover every reclaimed version on the bare reopened backing.
#[test]
fn purge_marker_survives_a_write_back_buffer_without_a_flush() {
    let backing: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let wrapper: Arc<dyn Store> = {
        // Constructed under this runtime so any Handle capture succeeds;
        // the runtime is dropped before any operation, so its flusher task
        // (if one was spawned) is never polled.
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        let store = {
            let _entered = runtime.enter();
            MemBufferStore::new(Arc::clone(&backing), MemBufferConfig::default())
        };
        drop(runtime);
        Arc::new(store)
    };

    let ops = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    ops.block_on(async move {
        // Sentinel through the wrapper: buffered only, absent on the backing
        // while the wrapper lives (nothing flushed it yet).
        let sentinel = RecordKey::from_slice(b"\x00S");
        wrapper
            .set(sentinel.clone(), Bytes::from_static(b"s"))
            .await
            .unwrap();
        assert!(
            matches!(
                backing.get(sentinel.clone()).await,
                Err(DbError::NotFound(_))
            ),
            "a buffered set must not reach the backing store on its own"
        );

        let gate = Arc::new(RepoTxGate::fresh());
        let mvcc = MvccStore::new(Arc::clone(&wrapper), Arc::clone(&gate));
        mvcc.set_retention(Retention::keep_history()).unwrap();
        let _v1 = write(&mvcc, "v1").await;
        let _v2 = write(&mvcc, "v2").await;
        let v3 = write(&mvcc, "v3").await;
        mvcc.record_purge_through(v3).await.unwrap();
        let removed = mvcc.purge_below_ts_through(u64::MAX, v3).await.unwrap();
        assert_eq!(
            removed, 1,
            "only v1 goes: v2 is the protected anchor at min_alive=3"
        );

        // Drop discards the dirty buffer without flushing it (best-effort
        // shutdown): the sentinel is gone with it.
        drop(mvcc);
        drop(wrapper);
        assert!(
            matches!(backing.get(sentinel).await, Err(DbError::NotFound(_))),
            "the buffer's dirty writes are lost on drop, by design"
        );

        // Reopen the bare backing: the marker still covers every reclaimed
        // version, v1 stays gone and refused, and the anchor v2 plus the
        // current v3 survive on the backing store.
        let reopened = MvccStore::new(Arc::clone(&backing), gate);
        assert_eq!(
            reopened.purge_through().await.unwrap(),
            v3,
            "the purge marker must survive the write-back buffer"
        );
        let versions: Vec<u64> = reopened
            .history_of(b"k")
            .await
            .unwrap()
            .iter()
            .map(|e| e.version)
            .collect();
        assert_eq!(
            versions,
            vec![v3 - 1, v3],
            "anchor v2 and current v3 remain"
        );
        assert_eq!(
            reopened.get_at(b"k", 1).await.unwrap(),
            None,
            "the reclaimed v1 is gone from the backing store"
        );
        assert!(matches!(
            reopened.pin_as_of(1).await,
            Err(DbError::AsOfBelowHistoryFloor { .. })
        ));
    });
}

/// A cancelled floor/marker caller must leave the metadata lock HELD by
/// the owning task until the `transact` settles, and the publication must
/// still land. The pause store suspends the metadata task inside the
/// batch; aborting the caller then proves the lock outlives it. Red on
/// the old code: the guard lived in the caller's future, so the abort
/// released the lock while the transaction was still in flight.
#[tokio::test]
async fn an_aborted_purge_caller_leaves_the_lock_with_the_metadata_task() {
    let backing = Arc::new(PausableStore::new());
    let buffered = Arc::new(MemBufferStore::new(
        Arc::clone(&backing) as Arc<dyn Store>,
        MemBufferConfig::default(),
    ));
    let mvcc = Arc::new(store_over(buffered as Arc<dyn Store>, 0).1);

    backing.arm();
    let caller = tokio::spawn({
        let mvcc = Arc::clone(&mvcc);
        async move { mvcc.record_purge_through(5).await }
    });
    backing.entered.notified().await;
    caller.abort();
    assert!(caller.await.unwrap_err().is_cancelled());
    assert!(
        mvcc.inner.history_floor_lock.try_lock().is_err(),
        "the owning metadata task still holds the lock"
    );
    backing.release();

    // Once the metadata task finishes, a fresh caller gets the lock and
    // the marker is durable on the bare backing — no flush, no dirty set.
    drop(mvcc.inner.history_floor_lock.lock().await);
    assert_eq!(mvcc.purge_through().await.unwrap(), 5, "cache published");
    mvcc.record_purge_through(9).await.unwrap();
    mvcc.record_purge_through(4).await.unwrap();
    drop(mvcc);
    let reopened = store_over(Arc::clone(&backing) as Arc<dyn Store>, 0).1;
    assert_eq!(reopened.purge_through().await.unwrap(), 9);
}

/// The same cancellation contract for a floor-bearing vacuum batch: the
/// ceiling is published by the owning task (2 after the first vacuum),
/// the second vacuum sees it and persists 3, and the reopened bare
/// backing refuses the read inside the floor.
#[tokio::test]
async fn an_aborted_vacuum_caller_still_publishes_the_floor_ceiling() {
    let backing = Arc::new(PausableStore::new());
    let buffered = Arc::new(MemBufferStore::new(
        Arc::clone(&backing) as Arc<dyn Store>,
        MemBufferConfig::default(),
    ));
    let mvcc = Arc::new(store_over(buffered as Arc<dyn Store>, 0).1);
    mvcc.set_retention(Retention::keep_history()).unwrap();
    for value in ["v1", "v2", "v3", "v4"] {
        write(&mvcc, value).await;
    }
    mvcc.set_retention(keep(Some(2), None)).unwrap();

    backing.arm();
    let caller = tokio::spawn({
        let mvcc = Arc::clone(&mvcc);
        async move { mvcc.vacuum_key(b"k", 4).await }
    });
    backing.entered.notified().await;
    caller.abort();
    assert!(caller.await.unwrap_err().is_cancelled());
    assert!(
        mvcc.inner.history_floor_lock.try_lock().is_err(),
        "the owning metadata task still holds the lock"
    );
    backing.release();

    // Wait for the task through the lock itself, then check the ceiling.
    drop(mvcc.inner.history_floor_lock.lock().await);
    assert_eq!(
        mvcc.inner
            .history_floor_ceiling
            .load(std::sync::atomic::Ordering::Acquire),
        2,
        "the first vacuum's exact floor was published"
    );

    mvcc.set_retention(keep(Some(1), None)).unwrap();
    mvcc.vacuum_key(b"k", 4).await.unwrap();
    assert_eq!(
        mvcc.inner
            .history_floor_ceiling
            .load(std::sync::atomic::Ordering::Acquire),
        3
    );
    drop(mvcc);
    let reopened = store_over(Arc::clone(&backing) as Arc<dyn Store>, 0).1;
    let floor_key: RecordKey = Bytes::from_static(&[0x00, b'F']).into();
    let floor = reopened.inner.history.get(floor_key).await.unwrap();
    assert_eq!(u64::from_le_bytes(floor.as_ref().try_into().unwrap()), 3);
    assert!(matches!(
        reopened.pin_as_of(2).await,
        Err(DbError::AsOfBelowHistoryFloor { .. })
    ));
}

/// A cancelled sweep must not leave reclaimed data visible in the overlay:
/// the whole removal — locks, `transact`, ts-index and overlay cleanup —
/// runs in the owned task. After the aborted sweep the durable v1 is gone
/// and so is its overlay copy; the second sweep then takes the lone
/// tombstone, and nothing of the row answers a current read. Red without
/// the owned task: the aborted caller never runs the overlay cleanup, and
/// the surviving v1 overlay entry resolves as the newest version.
#[tokio::test]
async fn cancelled_sweep_cannot_resurrect_a_deleted_row() {
    let backing = Arc::new(PausableStore::new());
    let buffered = Arc::new(MemBufferStore::new(
        Arc::clone(&backing) as Arc<dyn Store>,
        MemBufferConfig::default(),
    ));
    let mvcc = Arc::new(store_over(buffered as Arc<dyn Store>, 0).1);
    let v1 = write(&mvcc, "v1").await;
    mvcc.delete_versioned(RecordKey::from_slice(b"k"))
        .await
        .unwrap();
    assert!(
        mvcc.inner.overlay.get(b"k", v1).is_some(),
        "v1 sits in the overlay"
    );
    assert_eq!(mvcc.ts_index_len(), 2);

    backing.arm();
    let caller = tokio::spawn({
        let mvcc = mvcc.clone();
        async move { mvcc.vacuum_superseded(RecordKey::from_slice(b"k")).await }
    });
    backing.entered.notified().await;
    caller.abort();
    assert!(caller.await.unwrap_err().is_cancelled());
    backing.release();
    // The owned task's barrier: once we can take the metadata lock, its
    // `transact` and cleanup have settled.
    drop(mvcc.inner.history_floor_lock.lock().await);

    // v1 is reclaimed everywhere, without any reopen in between.
    assert!(
        mvcc.inner.overlay.get(b"k", v1).is_none(),
        "the overlay copy went with the removal, in the owned task"
    );
    let history = mvcc.history_of(b"k").await.unwrap();
    assert_eq!(history.len(), 1, "only the tombstone is left");
    assert!(history[0].value.is_empty(), "it is the tombstone");
    assert_eq!(mvcc.ts_index_len(), 1);
    assert!(mvcc.get_current_bytes(b"k").await.unwrap().is_none());

    // The second sweep takes the lone tombstone and forgets the cell.
    mvcc.vacuum_superseded(RecordKey::from_slice(b"k"))
        .await
        .unwrap();
    assert_eq!(mvcc.cell_count(), 0);
    assert_eq!(mvcc.overlay_len(), 0);
    assert_eq!(mvcc.ts_index_len(), 0);
    assert!(mvcc.history_of(b"k").await.unwrap().is_empty());
    assert!(mvcc.get_current_bytes(b"k").await.unwrap().is_none());
}
