//! A commit time is shared by the rows of its commit, and the last traces of a
//! deleted row do not stay for ever.

use std::future::{poll_fn, Future};
use std::pin::pin;
use std::sync::Arc;

use bytes::Bytes;
use shamir_storage::error::DbError;
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::{KvOp, RecordKey, Store};
use shamir_types::types::record_id::RecordId;

use crate::mvcc_store::tests::gc::helpers::{count_history_entries, make_mvcc};
use crate::mvcc_store::tests::gc::test_stores::pausable_store::PausableStore;
use crate::mvcc_store::{
    commit_time_value, is_older_than_those_below, newest_versions_above, ts_key, MvccStore,
    Retention,
};
use crate::repo_tx_gate::RepoTxGate;
use crate::version_codec::encode_version_key;
use shamir_storage::storage_membuffer::{MemBufferConfig, MemBufferStore};

fn row(key: &str) -> RecordKey {
    RecordKey::from(Bytes::copy_from_slice(key.as_bytes()))
}

/// One durable commit of `rows`; `None` deletes.
async fn commit(mvcc: &MvccStore, rows: &[(&str, Option<&'static str>)]) -> u64 {
    let ops = rows
        .iter()
        .map(|(key, value)| match value {
            Some(value) => KvOp::Set(row(key), Bytes::from_static(value.as_bytes())),
            None => KvOp::Remove(row(key)),
        })
        .collect();
    let guard = mvcc.inner.gate.assign_next_version_guarded();
    let version = guard.version();
    mvcc.apply_committed_ops(ops, version).await.unwrap();
    guard.commit();
    mvcc.inner.gate.mark_durable(version);
    version
}

async fn time_is_stored(mvcc: &MvccStore, version: u64) -> bool {
    match mvcc.history_store().get(ts_key(version).into()).await {
        Ok(_) => true,
        Err(DbError::NotFound(_)) => false,
        Err(error) => panic!("{error}"),
    }
}

fn by_age() -> Retention {
    Retention {
        max_age_secs: Some(100),
        max_count: None,
        min_count: None,
    }
}

async fn entries_of(mvcc: &MvccStore, key: &str) -> usize {
    mvcc.history_of(key.as_bytes()).await.unwrap().len()
}

/// Red before: the write of `a` removed the time both rows share, so the old
/// version of `b` had no age and stayed for ever.
#[tokio::test]
async fn a_row_of_an_old_commit_ages_out_after_another_row_went_first() {
    let mvcc = make_mvcc();
    mvcc.set_retention(by_age()).unwrap();
    mvcc.set_test_now(1);
    let shared = commit(&mvcc, &[("a", Some("a1")), ("b", Some("b1"))]).await;

    mvcc.set_test_now(2);
    for (key, value) in [("a", "a2"), ("b", "b2")] {
        mvcc.set_versioned(row(key), Bytes::from(value))
            .await
            .unwrap();
    }
    mvcc.set_test_now(200_000);
    mvcc.set_versioned(row("a"), Bytes::from_static(b"a3"))
        .await
        .unwrap();
    assert_eq!(entries_of(&mvcc, "a").await, 2);
    assert!(time_is_stored(&mvcc, shared).await, "`b` still uses it");

    mvcc.set_versioned(row("b"), Bytes::from_static(b"b3"))
        .await
        .unwrap();
    assert_eq!(entries_of(&mvcc, "b").await, 2);
    assert!(!time_is_stored(&mvcc, shared).await, "no row is left");
}

/// Red before: the first purge removed the shared time with the row `a`.
#[tokio::test]
async fn a_purge_by_age_keeps_the_time_for_the_rows_still_there() {
    let mvcc = make_mvcc();
    mvcc.set_retention(Retention::keep_history()).unwrap();
    mvcc.set_test_now(1);
    let shared = commit(&mvcc, &[("a", Some("a1")), ("b", Some("b1"))]).await;
    commit(&mvcc, &[("a", Some("a2"))]).await;
    // A later commit, so that `a2` and not `a1` is the anchor of `a`.
    commit(&mvcc, &[("c", Some("c1"))]).await;

    assert_eq!(mvcc.purge_below_ts(100).await.unwrap(), 1);
    assert!(time_is_stored(&mvcc, shared).await);

    commit(&mvcc, &[("b", Some("b2"))]).await;
    commit(&mvcc, &[("d", Some("d1"))]).await;
    assert_eq!(mvcc.purge_below_ts(100).await.unwrap(), 1);
    assert!(!time_is_stored(&mvcc, shared).await);
}

/// Red before: the tombstone, its time and the cell stayed for ever.
#[tokio::test]
async fn a_sweep_forgets_a_deleted_row_once_nothing_needs_it() {
    let mvcc = make_mvcc();
    mvcc.set_test_now(1);
    commit(&mvcc, &[("a", Some("a1"))]).await;
    let snapshot = mvcc.inner.gate.open_snapshot().await;
    let removed = commit(&mvcc, &[("a", None)]).await;

    mvcc.set_test_now(40_000);
    for due in mvcc.take_superseded() {
        mvcc.vacuum_superseded(due).await.unwrap();
    }
    assert_eq!(count_history_entries(&mvcc).await, 2, "a snapshot reads a1");

    drop(snapshot);
    mvcc.set_test_now(80_000);
    for due in mvcc.take_superseded() {
        mvcc.vacuum_superseded(due).await.unwrap();
    }
    assert_eq!(count_history_entries(&mvcc).await, 0);
    assert!(!time_is_stored(&mvcc, removed).await);
    assert_eq!(mvcc.cell_count(), 0);
    assert!(mvcc.inner.superseded.is_empty());
    assert_eq!(mvcc.get_current_bytes(b"a").await.unwrap(), None);
}

#[tokio::test]
async fn a_sweep_keeps_a_tombstone_inside_the_age_window() {
    let mvcc = make_mvcc();
    mvcc.set_retention(by_age()).unwrap();
    mvcc.set_test_now(1);
    commit(&mvcc, &[("a", Some("a1"))]).await;
    mvcc.set_test_now(90_000);
    commit(&mvcc, &[("a", None)]).await;

    // The old version was replaced at 90_000: its age counts from the
    // replacement, so at 150_000 it is 60s old — inside the 100s window,
    // kept next to the young tombstone. Both go once past the window.
    mvcc.set_test_now(150_000);
    for due in mvcc.take_superseded() {
        mvcc.vacuum_superseded(due).await.unwrap();
    }
    assert_eq!(count_history_entries(&mvcc).await, 2);

    mvcc.set_test_now(300_000);
    for due in mvcc.take_superseded() {
        mvcc.vacuum_superseded(due).await.unwrap();
    }
    assert_eq!(count_history_entries(&mvcc).await, 0);
}

/// The state a crash leaves between the removal of the old version and the
/// removal of the tombstone: the row stays deleted, and a purge finishes.
#[tokio::test]
async fn a_crash_between_two_removals_leaves_the_row_deleted() {
    let before = make_mvcc();
    before.set_test_now(1);
    let first = commit(&before, &[("a", Some("a1"))]).await;
    let removed = commit(&before, &[("a", None)]).await;
    let history = Arc::clone(before.history_store());
    history
        .remove(encode_version_key(b"a", first).into())
        .await
        .unwrap();

    let reopened = MvccStore::new(history, Arc::new(RepoTxGate::new(removed, 1)));
    assert_eq!(reopened.get_current_bytes(b"a").await.unwrap(), None);
    assert_eq!(reopened.purge_below_ts(100).await.unwrap(), 1);
    assert_eq!(count_history_entries(&reopened).await, 0);
    assert!(!time_is_stored(&reopened, removed).await);
    assert_eq!(reopened.get_current_bytes(b"a").await.unwrap(), None);
}

/// A purge over a store that is always ready gives its worker back.
#[tokio::test]
async fn purge_yields_between_batches() {
    let mvcc = make_mvcc();
    mvcc.set_retention(Retention::keep_history()).unwrap();
    mvcc.set_test_now(1);
    commit(&mvcc, &[("a", Some("a1"))]).await;
    commit(&mvcc, &[("a", Some("a2"))]).await;

    let mut purge = pin!(mvcc.purge_below_ts(100));
    let mut pending = 0;
    let purged = poll_fn(|cx| {
        let poll = purge.as_mut().poll(cx);
        pending += usize::from(poll.is_pending());
        poll
    })
    .await;
    purged.unwrap();
    assert!(pending >= 2, "yielded {pending} times");
}

/// A cancelled countdown must keep the shared-time lock with the owned
/// task: the second remover waits for it, and the shared time goes only
/// when its LAST row goes. Both variants pause the first sweep mid-batch
/// (at the floor `Set`, or at the countdown `Set` for a lone tombstone
/// without a floor); the aborted caller leaves the lock held, the second
/// vacuum of the other row stays pending until the release, and the
/// cleanup lands in the owning task. Red without the owned task: the
/// aborted caller drops the lock and skips the cleanup.
#[tokio::test]
async fn cancelled_shared_countdown_keeps_last_row_serialized() {
    for floor in [false, true] {
        let backing = Arc::new(PausableStore::new());
        let buffered = Arc::new(MemBufferStore::new(
            Arc::clone(&backing) as Arc<dyn Store>,
            MemBufferConfig::default(),
        ));
        let mvcc = Arc::new(MvccStore::new(
            buffered as Arc<dyn Store>,
            Arc::new(RepoTxGate::fresh()),
        ));
        mvcc.set_test_now(1);
        let a_rows: &[(&str, Option<&'static str>)] = if floor {
            &[("a", Some("a1")), ("b", None)]
        } else {
            &[("a", None), ("b", None)]
        };
        let shared = commit(&mvcc, a_rows).await;
        if floor {
            mvcc.set_test_now(2);
            commit(&mvcc, &[("a", Some("a2"))]).await;
        }

        backing.arm();
        let caller = tokio::spawn({
            let mvcc = Arc::clone(&mvcc);
            async move { mvcc.vacuum_superseded(row("a")).await }
        });
        backing.entered.notified().await;
        caller.abort();
        assert!(caller.await.unwrap_err().is_cancelled());
        assert!(
            mvcc.inner.shared_time_lock.try_lock().is_err(),
            "the owned task keeps the shared-time lock while paused"
        );

        // The second remover waits for the lock, before the release: its
        // owned worker polls the shared countdown lock and fires the
        // contention rendezvous only when that poll came back PENDING —
        // it is demonstrably queued behind the cancelled sweep. The
        // timeout keeps a regression from hanging the suite.
        let second = tokio::spawn({
            let mvcc = Arc::clone(&mvcc);
            async move { mvcc.vacuum_superseded(row("b")).await }
        });
        tokio::time::timeout(
            std::time::Duration::from_secs(5),
            mvcc.inner.shared_time_lock_contention.notified(),
        )
        .await
        .expect("the second remover reached the contested countdown");

        backing.release();
        second.await.unwrap().unwrap();

        assert!(!time_is_stored(&mvcc, shared).await, "the last row took it");
        assert!(mvcc.inner.overlay.get(b"a", shared).is_none());
        assert!(mvcc.inner.overlay.get(b"b", shared).is_none());
        assert_eq!(mvcc.ts_index_len(), usize::from(floor));
        if floor {
            assert_eq!(
                mvcc.get_current_bytes(b"a").await.unwrap(),
                Some(Bytes::from_static(b"a2")),
                "the surviving version answers"
            );
        } else {
            // The cancelled tombstone sweep still cleaned up: the owned
            // task forgot the cell with the removal.
            assert_eq!(mvcc.cell_count(), 0);
        }
    }
}

/// Red before the overlay guard: with an overlapping cleanup having
/// removed only the durable value, both the sweep and the purge took the
/// tombstone away while the older value was still visible in the overlay
/// — a current read resurrected the deleted row. Now both paths wait
/// (retry) until the older overlay copy is gone, then drop the lone
/// tombstone; the row stays absent throughout.
#[tokio::test]
async fn a_sweep_and_a_purge_wait_for_the_older_overlay_to_drain() {
    for purge in [false, true] {
        let mvcc = make_mvcc();
        mvcc.set_test_now(1);
        let v1 = mvcc
            .set_versioned(row("a"), Bytes::from_static(b"a1"))
            .await
            .unwrap();
        let tombstone = mvcc.delete_versioned(row("a")).await.unwrap();
        assert!(
            mvcc.inner.overlay.get(b"a", v1).is_some(),
            "undrained value"
        );

        // A partially completed overlapping cleanup: only the durable
        // value key is gone; the older overlay copy remains.
        mvcc.history_store()
            .remove(encode_version_key(b"a", v1).into())
            .await
            .unwrap();

        if purge {
            mvcc.purge_below_ts(u64::MAX).await.unwrap();
        } else {
            mvcc.vacuum_superseded(row("a")).await.unwrap();
        }
        // The tombstone stays: removing it would expose the older overlay.
        assert!(mvcc
            .history_store()
            .get(encode_version_key(b"a", tombstone).into())
            .await
            .is_ok());
        assert!(mvcc.get_current_bytes(b"a").await.unwrap().is_none());

        // The write drains: the overlay copy goes, the retry drops the
        // lone tombstone, and the row remains absent.
        mvcc.inner.overlay.remove(b"a", v1);
        if purge {
            mvcc.purge_below_ts(u64::MAX).await.unwrap();
        } else {
            mvcc.vacuum_superseded(row("a")).await.unwrap();
        }
        assert!(matches!(
            mvcc.history_store()
                .get(encode_version_key(b"a", tombstone).into())
                .await,
            Err(DbError::NotFound(_))
        ));
        assert!(mvcc.get_current_bytes(b"a").await.unwrap().is_none());
    }
}

/// #2836: after a stop the log of a table is the only place that knows the
/// versions of its direct writes.
#[tokio::test]
async fn the_newest_versions_are_read_from_the_end_of_a_log() {
    let history: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let newest = |above, journaled: fn(u64) -> bool| {
        let history = Arc::clone(&history);
        async move {
            newest_versions_above(history.as_ref(), above, journaled)
                .await
                .unwrap()
                .map(|newest| (newest.highest, newest.unjournaled))
        }
    };
    assert_eq!(newest(0, |_| false).await, None, "empty log");

    let mvcc = MvccStore::new(Arc::clone(&history), Arc::new(RepoTxGate::fresh()));
    // More than one batch of commit times.
    for _ in 0..40 {
        let key = RecordKey::from_slice(RecordId::new().as_bytes());
        mvcc.set_versioned(key, Bytes::from_static(b"row"))
            .await
            .unwrap();
    }
    // A row whose id is no time stands among the commit times.
    let mut id = [0; 16];
    id[8] = 39;
    mvcc.set_versioned(RecordKey::from_slice(&id), Bytes::from_static(b"row"))
        .await
        .unwrap();

    assert_eq!(newest(0, |_| false).await, Some((41, Some(41))));
    assert_eq!(newest(40, |_| false).await, Some((41, Some(41))));
    assert_eq!(newest(41, |_| false).await, None);
    assert_eq!(newest(0, |v| v > 3).await, Some((41, Some(3))));
    assert_eq!(newest(3, |v| v > 3).await, Some((41, None)));
    assert_eq!(newest(u64::MAX, |_| false).await, None);
}

/// #2836 — an earlier build hid version 8 after a stop and gave 6 and 7 again:
/// they are newer than 8, which stands above them.
#[tokio::test]
async fn a_version_older_than_those_below_it_is_found() {
    let log = InMemoryStore::new();
    for (version, millis) in [(5, 500), (6, 900), (7, 910), (8, 510)] {
        let time = commit_time_value(millis, &[]);
        log.set(ts_key(version).into(), time).await.unwrap();
    }
    let older = |version, below| is_older_than_those_below(&log, version, below);
    assert!(older(8, 7).await.unwrap());
    assert!(!older(6, 5).await.unwrap(), "written in this order");
    assert!(!older(8, 4).await.unwrap(), "nothing below");
    assert!(!older(9, 7).await.unwrap(), "no such version");
}
