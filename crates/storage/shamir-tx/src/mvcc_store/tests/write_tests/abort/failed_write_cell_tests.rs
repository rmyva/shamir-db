//! #2836 — the version a row is known under while a direct write appends it,
//! and after that append has failed.

use std::sync::atomic::Ordering;
use std::sync::Arc;

use bytes::Bytes;
use shamir_storage::error::DbResult;
use shamir_storage::types::{KvOp, RecordKey, Store};

use super::error_tests::barrier_fault_store::BarrierFaultStore;
use crate::mvcc_store::tests::gc::helpers::make_gate;
use crate::mvcc_store::tests::gc::test_stores::make_failing_history_mvcc;
use crate::mvcc_store::MvccStore;
use crate::repo_tx_gate::RepoTxGate;

#[derive(Clone, Copy, Debug)]
enum Kind {
    Set,
    Delete,
}

const KINDS: [Kind; 2] = [Kind::Set, Kind::Delete];

fn row() -> RecordKey {
    RecordKey::from(Bytes::from_static(b"row"))
}

async fn write(mvcc: &MvccStore, kind: Kind) -> DbResult<u64> {
    let deferred = match kind {
        Kind::Set => {
            mvcc.set_versioned_deferred(row(), Bytes::from_static(b"new"))
                .await?
        }
        Kind::Delete => mvcc.delete_versioned_deferred(row()).await?,
    };
    let version = deferred.version();
    deferred.complete().await;
    Ok(version)
}

async fn seed(mvcc: &MvccStore) -> u64 {
    mvcc.set_versioned(row(), Bytes::from_static(b"old"))
        .await
        .unwrap()
}

/// A store whose next append of a row waits, and the row in version 1.
async fn parked(gate: &Arc<RepoTxGate>) -> (Arc<BarrierFaultStore>, Arc<MvccStore>) {
    let history = Arc::new(BarrierFaultStore::new());
    let mvcc = Arc::new(MvccStore::new(
        Arc::clone(&history) as Arc<dyn Store>,
        Arc::clone(gate),
    ));
    assert_eq!(seed(&mvcc).await, 1);
    history.arm();
    (history, mvcc)
}

/// Red while the cell kept the version of the failed append: whoever had read
/// the row before it was refused, although nobody had written the row.
#[tokio::test]
async fn a_failed_append_gives_the_row_its_version_back() {
    for kind in KINDS {
        let (mvcc, history) = make_failing_history_mvcc(make_gate());
        let seeded = seed(&mvcc).await;
        history.fail_set.store(true, Ordering::Relaxed);
        assert!(write(&mvcc, kind).await.is_err());
        history.fail_set.store(false, Ordering::Relaxed);

        assert_eq!(mvcc.live_version(b"row"), Some(seeded), "{kind:?}");
        assert_eq!(
            mvcc.get_at_versioned(b"row", u64::MAX).await.unwrap(),
            (seeded, Some(Bytes::from_static(b"old"))),
            "{kind:?}"
        );
        let next = write(&mvcc, kind).await.unwrap();
        assert_eq!(mvcc.live_version(b"row"), Some(next), "{kind:?}");
    }
}

/// A row no process has touched has no version in memory, and none after it.
#[tokio::test]
async fn a_failed_append_leaves_an_unknown_version_unknown() {
    for kind in KINDS {
        let (mvcc, history) = make_failing_history_mvcc(make_gate());
        history.fail_set.store(true, Ordering::Relaxed);
        assert!(write(&mvcc, kind).await.is_err());
        assert_eq!(mvcc.live_version(b"row"), None, "{kind:?}");
    }
}

/// The version is raised before the bytes are there. The read says which
/// version its bytes have.
#[tokio::test]
async fn a_read_beside_an_append_names_the_version_it_has() {
    for kind in KINDS {
        let gate = make_gate();
        let (history, mvcc) = parked(&gate).await;
        let writer = Arc::clone(&mvcc);
        let task = tokio::spawn(async move { write(&writer, kind).await });
        history.entered.notified().await;

        assert_eq!(mvcc.version_of(b"row"), 2, "{kind:?}");
        assert_eq!(
            mvcc.get_at_versioned(b"row", 2).await.unwrap(),
            (1, Some(Bytes::from_static(b"old"))),
            "{kind:?}"
        );
        history.release.notify_one();
        assert_eq!(task.await.unwrap().unwrap(), 2);
        let expected = match kind {
            Kind::Set => Some(Bytes::from_static(b"new")),
            Kind::Delete => None,
        };
        assert_eq!(
            mvcc.get_at_versioned(b"row", 2).await.unwrap(),
            (2, expected),
            "{kind:?}"
        );
    }
}

/// The drain replays an older commit of the row while the append waits.
///
/// Red if the cell went back to what it held before the append: version 1, and
/// every read took the row from there, past the replayed commit.
#[tokio::test]
async fn a_commit_replayed_below_a_failed_append_stays_visible() {
    for kind in KINDS {
        let gate = make_gate();
        let (history, mvcc) = parked(&gate).await;
        let commit = gate.assign_next_version_guarded();
        let writer = Arc::clone(&mvcc);
        let task = tokio::spawn(async move { write(&writer, kind).await });
        history.entered.notified().await;

        let ops = [KvOp::Set(row(), Bytes::from_static(b"replayed"))];
        mvcc.write_committed_to_history(&ops, commit.version())
            .await
            .unwrap();
        commit.commit();
        history.fail.store(true, Ordering::SeqCst);
        history.release.notify_one();
        assert!(task.await.unwrap().is_err(), "{kind:?}");

        assert_eq!(gate.visible_floor(), 3, "{kind:?}");
        assert_eq!(
            mvcc.get_current(row()).await.unwrap().as_deref(),
            Some(&b"replayed"[..]),
            "{kind:?}"
        );
    }
}

/// A newer write of the row has ended meanwhile.
#[tokio::test]
async fn a_failed_append_leaves_a_newer_version_alone() {
    let gate = make_gate();
    let (history, mvcc) = parked(&gate).await;
    let writer = Arc::clone(&mvcc);
    let task = tokio::spawn(async move { write(&writer, Kind::Delete).await });
    history.entered.notified().await;
    let newer = mvcc
        .set_versioned_no_wait(row(), Bytes::from_static(b"newer"))
        .await
        .unwrap();

    history.fail.store(true, Ordering::SeqCst);
    history.release.notify_one();
    assert!(task.await.unwrap().is_err());
    assert_eq!(mvcc.live_version(b"row"), Some(newer));
    assert_eq!(
        mvcc.get_current(row()).await.unwrap().as_deref(),
        Some(&b"newer"[..])
    );
}
