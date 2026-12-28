//! #2640 — a failed history `transact` must never cost a committed value
//! through the superseded-row sweep.
//!
//! A failed write bumps the row's cell to the attempted version before the
//! log write; the compensating cleanup removes that version's keys, but the
//! cell keeps the phantom version and the row is noted superseded. The
//! sweep then hands the phantom to `vacuum_scan` as `keep_from`; once the
//! durable watermark has skipped past the aborted version every guard
//! drops and the last committed value was reclaimed. Each test seeds a
//! committed value, injects a failed `history.transact` (single write,
//! batch, delete), reads, commits a filler row so the sweep stops
//! deferring, sweeps `k` with no live snapshot, reads and reopens.
use crate::mvcc_store::tests::gc::helpers::make_gate;
use crate::mvcc_store::tests::gc::test_stores::make_failing_history_mvcc;
use crate::mvcc_store::MvccStore;
use crate::mvcc_store::Retention;
use bytes::Bytes;
use shamir_storage::types::RecordKey;
use std::sync::atomic::Ordering;

/// Which write path fails.
enum Failed {
    Single,
    Batch,
    Delete,
}

/// Seed `k` = `b"v5"` at frozen time 1, inject the failing write, assert
/// the committed value reads immediately, then sweep `k` and assert it
/// still reads in the live store and after a reopen.
async fn sweep_after_failed(failed: Failed) {
    let (mvcc, history) = make_failing_history_mvcc(make_gate());
    mvcc.set_test_now(1);
    let k = RecordKey::from(Bytes::from_static(b"k"));
    mvcc.set_versioned(k.clone(), Bytes::from_static(b"v5"))
        .await
        .unwrap();

    history.fail_set.store(true, Ordering::Relaxed);
    let result = match failed {
        Failed::Single => {
            mvcc.set_versioned(k.clone(), Bytes::from_static(b"v6"))
                .await
        }
        Failed::Batch => {
            mvcc.set_versioned_many(vec![
                (
                    RecordKey::from(Bytes::from_static(b"o")),
                    Bytes::from_static(b"o"),
                ),
                (k.clone(), Bytes::from_static(b"v6")),
            ])
            .await
        }
        Failed::Delete => mvcc.delete_versioned(k.clone()).await,
    };
    assert!(result.is_err(), "the injected fault must fail the write");
    history.fail_set.store(false, Ordering::Relaxed);
    assert_eq!(
        mvcc.get_current(k.clone()).await.unwrap().as_deref(),
        Some(&b"v5"[..]),
        "immediately after the failed write the committed value must read"
    );

    mvcc.set_versioned(
        RecordKey::from(Bytes::from_static(b"o")),
        Bytes::from_static(b"o"),
    )
    .await
    .unwrap();
    assert_eq!(
        mvcc.get_current(RecordKey::from(Bytes::from_static(b"o")))
            .await
            .unwrap()
            .as_deref(),
        Some(&b"o"[..])
    );

    mvcc.set_test_now(40_000);
    mvcc.vacuum_superseded(k.clone()).await.unwrap();
    assert_eq!(
        mvcc.get_current(k.clone()).await.unwrap().as_deref(),
        Some(&b"v5"[..]),
        "the sweep must not reclaim the committed value behind the \
         phantom cell version"
    );

    let reopened = MvccStore::new(mvcc.history_store().clone(), make_gate());
    assert_eq!(
        reopened.get_current(k).await.unwrap().as_deref(),
        Some(&b"v5"[..]),
        "after a reopen the committed value must still be there"
    );
}

#[tokio::test]
async fn sweep_after_failed_single_write_keeps_committed_value() {
    sweep_after_failed(Failed::Single).await;
}

#[tokio::test]
async fn sweep_after_failed_batch_keeps_committed_value() {
    sweep_after_failed(Failed::Batch).await;
}

#[tokio::test]
async fn sweep_after_failed_delete_keeps_committed_value() {
    sweep_after_failed(Failed::Delete).await;
}

/// F2 — after a failed write the cell keeps the phantom version, which is
/// not an old version. Ranking old versions against it shifts each one an
/// index down, so with `min_count = max_count = 1` the guaranteed old
/// version was reclaimed and the previous value became unreadable by
/// `AS OF`. The scan now ranks against the newest version actually
/// present, the same phantom the `keep_from` floor handles (#2640).
#[tokio::test]
async fn sweep_after_failed_write_keeps_the_guaranteed_old_floor() {
    let (mvcc, history) = make_failing_history_mvcc(make_gate());
    mvcc.set_test_now(1);
    mvcc.set_retention(Retention {
        max_age_secs: None,
        max_count: Some(1),
        min_count: Some(1),
    })
    .unwrap();
    let k = RecordKey::from(Bytes::from_static(b"k"));
    mvcc.set_versioned(k.clone(), Bytes::from_static(b"a"))
        .await
        .unwrap();
    let first = mvcc.version_of(k.as_slice());
    mvcc.set_versioned(k.clone(), Bytes::from_static(b"b"))
        .await
        .unwrap();
    let second = mvcc.version_of(k.as_slice());

    // The failed write leaves the cell on the phantom version.
    history.fail_set.store(true, Ordering::Relaxed);
    assert!(mvcc
        .set_versioned(k.clone(), Bytes::from_static(b"c"))
        .await
        .is_err());
    history.fail_set.store(false, Ordering::Relaxed);

    // A filler write advances the durable watermark past the phantom.
    mvcc.set_versioned(
        RecordKey::from(Bytes::from_static(b"o")),
        Bytes::from_static(b"o"),
    )
    .await
    .unwrap();

    mvcc.set_test_now(40_000);
    mvcc.vacuum_superseded(k.clone()).await.unwrap();

    assert_eq!(
        mvcc.get_current(k.clone()).await.unwrap().as_deref(),
        Some(&b"b"[..]),
        "the current value must read"
    );
    assert_eq!(
        mvcc.get_at(k.as_slice(), second).await.unwrap(),
        Some(Bytes::from_static(b"b")),
        "the old version that was current at failure time must read"
    );
    assert_eq!(
        mvcc.get_at(k.as_slice(), first).await.unwrap(),
        Some(Bytes::from_static(b"a")),
        "the guaranteed old version below the phantom cell must survive \
         the sweep"
    );
    assert_eq!(
        mvcc.history_of(k.as_slice()).await.unwrap().len(),
        2,
        "current + one guaranteed old version, no phantom entry"
    );
}
