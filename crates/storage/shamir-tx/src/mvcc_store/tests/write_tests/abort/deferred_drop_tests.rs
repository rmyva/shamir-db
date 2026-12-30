//! #2822 — what a deferred write leaves behind when it is not completed.

use std::sync::atomic::Ordering;
use std::sync::Arc;

use bytes::Bytes;
use shamir_storage::error::{DbError, DbResult};
use shamir_storage::types::{RecordKey, Store};

use super::error_tests::barrier_fault_store::BarrierFaultStore;
use crate::mvcc_store::tests::gc::helpers::{make_gate, make_mvcc_with_gate};
use crate::mvcc_store::tests::gc::test_stores::make_failing_history_mvcc;
use crate::mvcc_store::MvccStore;
use crate::repo_tx_gate::RepoTxGate;

const KINDS: [Kind; 3] = [Kind::Insert, Kind::Set, Kind::Delete];

#[derive(Clone, Copy, Debug)]
enum Kind {
    Insert,
    Set,
    Delete,
}

fn row() -> RecordKey {
    RecordKey::from(Bytes::from_static(b"row"))
}

/// Prepare one deferred write; `complete` decides whether it is finished or
/// dropped.
async fn write(mvcc: &MvccStore, kind: Kind, complete: bool) -> DbResult<()> {
    let value = Bytes::from_static(b"new");
    match kind {
        Kind::Insert => {
            let fresh = RecordKey::from(Bytes::from_static(b"fresh"));
            let deferred = mvcc
                .set_versioned_many_append_only_deferred(vec![(fresh, value)])
                .await?;
            if complete {
                deferred.complete().await;
            }
        }
        Kind::Set => {
            let deferred = mvcc.set_versioned_deferred(row(), value).await?;
            if complete {
                deferred.complete().await;
            }
        }
        Kind::Delete => {
            let deferred = mvcc.delete_versioned_deferred(row()).await?;
            if complete {
                deferred.complete().await;
            }
        }
    }
    Ok(())
}

async fn seed(mvcc: &MvccStore) -> u64 {
    mvcc.set_versioned(row(), Bytes::from_static(b"old"))
        .await
        .unwrap()
}

/// An unsettled version is held below the floor, further writes are refused.
async fn assert_fenced(gate: &RepoTxGate, mvcc: &MvccStore, floor: u64, kind: Kind) {
    assert!(gate.writes_fenced(), "{kind:?} must fence");
    assert!(gate.requires_reopen(), "{kind:?} must ask for a reopen");
    assert_eq!(gate.visible_floor(), floor, "{kind:?} must stay unsettled");
    assert!(
        matches!(
            mvcc.set_versioned(row(), Bytes::from_static(b"later"))
                .await,
            Err(DbError::RepoRequiresReopen(_))
        ),
        "{kind:?}: a fenced repository refuses writes"
    );
}

/// Nothing was written, so nothing can be in doubt.
///
/// Red before the repair: the drop of the empty batch fenced the repository.
#[tokio::test]
async fn an_empty_deferred_batch_drops_without_a_fence() {
    let gate = make_gate();
    let mvcc = make_mvcc_with_gate(Arc::clone(&gate));
    let empty = mvcc
        .set_versioned_many_append_only_deferred(Vec::new())
        .await
        .unwrap();
    assert_eq!(empty.max_version(), 0);
    drop(empty);
    assert!(!gate.writes_fenced());
    assert!(!gate.requires_reopen());
    assert_eq!(gate.version_allocation_high_water_mark(), 0);
    assert_eq!(seed(&mvcc).await, 1);
}

#[tokio::test]
async fn a_prepared_write_that_is_dropped_fences() {
    for kind in KINDS {
        let gate = make_gate();
        let mvcc = make_mvcc_with_gate(Arc::clone(&gate));
        let floor = seed(&mvcc).await;
        write(&mvcc, kind, false).await.unwrap();
        assert_fenced(&gate, &mvcc, floor, kind).await;
    }
}

/// The storage queues the append before it answers. A write dropped while it
/// waits for the answer may still become durable, so its version must not
/// count as aborted.
///
/// Red before the repair for the insert: its ordinary guard marked the version
/// aborted and the floor passed a row nobody had indexed.
#[tokio::test]
async fn a_write_dropped_while_its_append_is_awaited_fences() {
    for kind in KINDS {
        let gate = make_gate();
        let history = Arc::new(BarrierFaultStore::new());
        let mvcc = Arc::new(MvccStore::new(
            Arc::clone(&history) as Arc<dyn Store>,
            Arc::clone(&gate),
        ));
        let floor = seed(&mvcc).await;
        history.arm();
        let writer = Arc::clone(&mvcc);
        let task = tokio::spawn(async move { write(&writer, kind, true).await });
        history.entered.notified().await;
        task.abort();
        assert!(task.await.unwrap_err().is_cancelled());
        assert_fenced(&gate, &mvcc, floor, kind).await;
    }
}

/// An append that failed and was cleaned up is known to be absent: the version
/// settles and the repository goes on.
///
/// Red if the compensation merely drops the fail-closed guards.
#[tokio::test]
async fn a_failed_append_settles_without_a_reopen() {
    for kind in KINDS {
        let gate = make_gate();
        let (mvcc, history) = make_failing_history_mvcc(Arc::clone(&gate));
        let seeded = seed(&mvcc).await;
        history.fail_set.store(true, Ordering::Relaxed);
        assert!(write(&mvcc, kind, true).await.is_err());
        history.fail_set.store(false, Ordering::Relaxed);
        assert!(!gate.writes_fenced(), "{kind:?}");
        assert!(!gate.requires_reopen(), "{kind:?}");
        assert_eq!(gate.visible_floor(), seeded + 1, "{kind:?}");
        assert_eq!(gate.durable_watermark(), seeded + 1, "{kind:?}");
        assert_eq!(
            mvcc.get_current(row()).await.unwrap().as_deref(),
            Some(&b"old"[..]),
            "{kind:?}: the earlier value stays"
        );
        write(&mvcc, kind, true).await.unwrap();
        assert_eq!(gate.visible_floor(), seeded + 2, "{kind:?}");
    }
}
