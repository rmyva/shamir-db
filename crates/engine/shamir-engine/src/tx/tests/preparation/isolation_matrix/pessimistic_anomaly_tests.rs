//! Isolation-matrix anomaly schedules for `Pessimistic` (Level-3).
//!
//! Pins the cells previously unverified for Pessimistic isolation: dirty
//! read (guaranteed absent — reads resolve to latest COMMITTED state),
//! repeated read, phantom and cross-row read skew (allowed — reads retain
//! latest-committed state with per-key locks only), and write skew
//! (guaranteed absent — a held read lock blocks the conflicting write and
//! the wound-wait policy aborts the younger tx).

use std::sync::Arc;

use tokio::sync::oneshot;

use shamir_query_builder::write::field_dictionary::LocalFieldDictionary;
use shamir_query_builder::{filter, Query};
use shamir_query_types::read::FieldId;
use shamir_storage::error::DbError;
use shamir_storage::types::RecordKey;
use shamir_tx::IsolationLevel;
use shamir_types::core::interner::TouchInd;
use shamir_types::types::common::new_map;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;

use shamir_engine_query::query::filter::FilterContext;

use crate::table::{TableConfig, TableManager};
use crate::tx::CommitError;
use std::future::Future;
use std::task::Poll;

use super::support::{bounded, collect_stream_bounded, make_repo};

/// Pessimistic dirty read (SNAPSHOT-WRITER schedule): while another tx
/// holds a staged (uncommitted) update, a Pessimistic reader must see the
/// latest COMMITTED value only. Not a level-wide schedule: the writer is
/// Snapshot-isolated, which bypasses the per-key lock registry entirely.
#[tokio::test]
async fn pessimistic_dirty_read_guaranteed_against_snapshot_writer() {
    let repo = make_repo();
    repo.add_table_for_test(TableConfig::new("t"));
    let tbl = repo.get_table("t").await.unwrap();

    let rid = tbl.insert(&InnerValue::Str("v0".into())).await.unwrap();

    let (reader, _gr) = repo.begin_tx(IsolationLevel::Pessimistic).await.unwrap();
    let (mut writer, _gw) = repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();

    // Writer stages v1 but does NOT commit.
    tbl.update_tx(rid, &InnerValue::Str("v1".into()), Some(&mut writer))
        .await
        .unwrap();

    // The Pessimistic reader must see committed v0, never staged v1.
    assert!(matches!(
        tbl.read_one_tx(rid, Some(&reader)).await.unwrap(),
        InnerValue::Str(ref s) if s == "v0"
    ));

    let writer_out = bounded("writer commit", repo.commit_tx(writer))
        .await
        .unwrap();
    assert!(writer_out.commit_version > reader.snapshot_version);
    bounded("reader commit", repo.commit_tx(reader))
        .await
        .unwrap();
}

// Allowed: docs/guide-docs/KNOWN_LIMITATIONS.md §1 — Pessimistic reads retain latest-committed state with locks. SNAPSHOT-WRITER schedule: the Snapshot writer bypasses the lock registry, so nothing blocks it.
#[tokio::test]
async fn pessimistic_repeated_read_allowed_against_snapshot_writer() {
    let repo = make_repo();
    repo.add_table_for_test(TableConfig::new("t"));
    let tbl = repo.get_table("t").await.unwrap();

    let rid = tbl.insert(&InnerValue::Str("v0".into())).await.unwrap();

    let (t1, _g1) = repo.begin_tx(IsolationLevel::Pessimistic).await.unwrap();
    assert!(
        matches!(tbl.read_one_tx(rid, Some(&t1)).await.unwrap(), InnerValue::Str(ref s) if s == "v0")
    );

    // A concurrent Snapshot tx commits v1 after T1's first read.
    let (mut t2, _g2) = repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();
    tbl.update_tx(rid, &InnerValue::Str("v1".into()), Some(&mut t2))
        .await
        .unwrap();
    let t2_out = bounded("T2 commit", repo.commit_tx(t2)).await.unwrap();
    assert!(t2_out.commit_version > t1.snapshot_version);

    // The non-repeatable read occurs: T1's second read sees the NEW value.
    assert!(
        matches!(tbl.read_one_tx(rid, Some(&t1)).await.unwrap(), InnerValue::Str(ref s) if s == "v1")
    );
    bounded("T1 commit", repo.commit_tx(t1)).await.unwrap();
}

// Allowed: docs/guide-docs/KNOWN_LIMITATIONS.md §1 — Pessimistic reads retain latest-committed state with locks. SNAPSHOT-WRITER schedule: the Snapshot writer bypasses the lock registry, so it can rewrite both rows between T1's reads.
#[tokio::test]
async fn pessimistic_cross_row_read_skew_allowed_against_snapshot_writer() {
    let repo = make_repo();
    repo.add_table_for_test(TableConfig::new("t"));
    let tbl = repo.get_table("t").await.unwrap();

    let rid_a = tbl.insert(&InnerValue::Str("a0".into())).await.unwrap();
    let rid_b = tbl.insert(&InnerValue::Str("b0".into())).await.unwrap();

    let (t1, _g1) = repo.begin_tx(IsolationLevel::Pessimistic).await.unwrap();
    assert!(
        matches!(tbl.read_one_tx(rid_a, Some(&t1)).await.unwrap(), InnerValue::Str(ref s) if s == "a0")
    );

    // A concurrent Snapshot tx rewrites BOTH rows between T1's two reads.
    let (mut t2, _g2) = repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();
    tbl.update_tx(rid_a, &InnerValue::Str("a1".into()), Some(&mut t2))
        .await
        .unwrap();
    tbl.update_tx(rid_b, &InnerValue::Str("b1".into()), Some(&mut t2))
        .await
        .unwrap();
    let t2_out = bounded("T2 commit", repo.commit_tx(t2)).await.unwrap();
    assert!(t2_out.commit_version > t1.snapshot_version);

    // Read skew occurs: old A, NEW B in the same open transaction.
    assert!(
        matches!(tbl.read_one_tx(rid_b, Some(&t1)).await.unwrap(), InnerValue::Str(ref s) if s == "b1")
    );
    bounded("T1 commit", repo.commit_tx(t1)).await.unwrap();
}

// Allowed: docs/guide-docs/KNOWN_LIMITATIONS.md §1 — Pessimistic locks are per-key; PLAIN NON-TX INSERT schedule: the insert takes no tx locks at all, so nothing can block it.
#[tokio::test]
async fn pessimistic_phantom_allowed_against_plain_non_tx_insert() {
    let repo = make_repo();
    repo.add_table_for_test(TableConfig::new("t"));
    let tbl = repo.get_table("t").await.unwrap();

    let seed_a = tbl.insert(&InnerValue::Str("a".into())).await.unwrap();
    let seed_b = tbl.insert(&InnerValue::Str("b".into())).await.unwrap();

    let (t1, _g1) = repo.begin_tx(IsolationLevel::Pessimistic).await.unwrap();
    let first = collect_stream_bounded(tbl.list_stream_tx(Some(&t1), 2)).await;
    assert_eq!(first.len(), 2);

    // A concurrent plain insert commits a phantom row into the scanned
    // range; Pessimistic locks are per-key, so nothing blocks it.
    let phantom = tbl
        .insert(&InnerValue::Str("phantom".into()))
        .await
        .unwrap();

    let second = collect_stream_bounded(tbl.list_stream_tx(Some(&t1), 2)).await;
    assert_eq!(
        second.len(),
        3,
        "the phantom insert must appear in the re-scan"
    );
    assert!(second.iter().any(|(rid, _)| *rid == phantom));
    assert!(second.iter().any(|(rid, _)| *rid == seed_a));
    assert!(second.iter().any(|(rid, _)| *rid == seed_b));
    bounded("T1 commit", repo.commit_tx(t1)).await.unwrap();
}

/// Pessimistic write skew: T1 and T2 read both rows, then each writes the
/// OTHER row it only read. T2 (younger) attempts its Exclusive upgrade on
/// `x` first — it parks on T1's Shared lock — and only after an explicit
/// `poll_fn`/oneshot Pending handshake proves that upgrade is parked does
/// T1 (older, wound-wait winner) upgrade on `y`, wounding T2. T2's update
/// aborts with exactly the wound-wait `DbError::Conflict` ("wounded") and
/// its commit with `CommitError::Wounded`, so the anomaly never
/// materializes. Whole schedule bounded.
#[tokio::test]
async fn pessimistic_write_skew_guaranteed() {
    let repo = make_repo();
    repo.add_table_for_test(TableConfig::new("t"));
    let tbl = repo.get_table("t").await.unwrap();

    let rid_x = tbl.insert(&InnerValue::Str("x0".into())).await.unwrap();
    let rid_y = tbl.insert(&InnerValue::Str("y0".into())).await.unwrap();

    let (t1, _g1) = repo.begin_tx(IsolationLevel::Pessimistic).await.unwrap();
    let (t2, _g2) = repo.begin_tx(IsolationLevel::Pessimistic).await.unwrap();
    assert!(
        t1.tx_id.0 < t2.tx_id.0,
        "T1 must be older (smaller tx_id) to win wound-wait"
    );

    // Both txs read both rows (Shared locks on x and y).
    assert!(
        matches!(tbl.read_one_tx(rid_x, Some(&t1)).await.unwrap(), InnerValue::Str(ref s) if s == "x0")
    );
    assert!(
        matches!(tbl.read_one_tx(rid_y, Some(&t1)).await.unwrap(), InnerValue::Str(ref s) if s == "y0")
    );
    assert!(
        matches!(tbl.read_one_tx(rid_x, Some(&t2)).await.unwrap(), InnerValue::Str(ref s) if s == "x0")
    );
    assert!(
        matches!(tbl.read_one_tx(rid_y, Some(&t2)).await.unwrap(), InnerValue::Str(ref s) if s == "y0")
    );

    // T2 (younger) tries the write-skew write on x — it parks on T1's
    // Shared lock until the wound arrives, then must not commit.
    // Determinism: the update future is wrapped in `std::future::poll_fn`;
    // on the first `Poll::Pending` it signals the oneshot (proving the
    // Exclusive upgrade is parked on T1's held Shared lock) and returns
    // Pending, then is awaited normally.
    let tbl2 = tbl.clone();
    let repo2 = Arc::clone(&repo);
    let (t2_parked_tx, t2_parked_rx) = oneshot::channel::<()>();
    let t2_task = tokio::spawn(async move {
        let mut t2 = t2;
        let x1 = InnerValue::Str("x1".into());
        let mut upd = Box::pin(tbl2.update_tx(rid_x, &x1, Some(&mut t2)));
        let mut signal = Some(t2_parked_tx);
        let update = std::future::poll_fn(|cx| match upd.as_mut().poll(cx) {
            Poll::Pending => {
                // First Pending poll: the write-skew Exclusive upgrade is
                // provably parked on T1's held Shared lock — signal, then
                // wait for the wound.
                if let Some(s) = signal.take() {
                    let _ = s.send(());
                }
                Poll::Pending
            }
            ready => ready,
        })
        .await;
        drop(upd);
        drop(x1);
        let commit = bounded("T2 commit", repo2.commit_tx(t2)).await;
        (update, commit)
    });

    // Proceed only after T2's upgrade has PROVABLY polled Pending on T1's
    // held Shared lock.
    bounded("T2 write-skew park handshake", t2_parked_rx)
        .await
        .expect("T2 dropped the handshake channel");

    // T1 (older, wound-wait winner) writes y: this wounds T2 and, once T2
    // releases its Shared lock on y, proceeds.
    let mut t1 = t1;
    bounded(
        "T1 write-skew upgrade write",
        tbl.update_tx(rid_y, &InnerValue::Str("y1".into()), Some(&mut t1)),
    )
    .await
    .expect("T1 hung on its write-skew write — wound-wait regression");
    let t1_out = bounded("T1 commit", repo.commit_tx(t1)).await.unwrap();

    let (t2_update, t2_commit) = bounded("T2 writer task", t2_task)
        .await
        .expect("T2 task panicked");
    assert!(
        matches!(&t2_update, Err(DbError::Conflict(msg)) if msg.contains("wounded")),
        "the write-skew writer's blocked update must abort with the exact \
         wound-wait Conflict; got {t2_update:?}"
    );
    assert!(
        matches!(t2_commit, Err(CommitError::Wounded { .. })),
        "the wounded write-skew writer must not commit; got {t2_commit:?}"
    );

    // No write skew: T1's write landed, T2's did not.
    assert!(matches!(tbl.get(rid_x).await.unwrap(), InnerValue::Str(ref s) if s == "x0"));
    assert!(matches!(tbl.get(rid_y).await.unwrap(), InnerValue::Str(ref s) if s == "y1"));
    assert!(t1_out.commit_version > t1_out.snapshot_version);
}

// ===========================================================================
// Same-level (Pessimistic writer) schedules — the lock registry is engaged
// on BOTH sides, so outcomes differ from the Snapshot-writer cells above.
// ===========================================================================

/// Pessimistic dirty read with a SAME-LEVEL writer: the older Pessimistic
/// writer stages v1 through the real Exclusive lock path and HOLDS it; the
/// younger Pessimistic reader's `read_one_tx` (Shared request on the same
/// key) provably parks on that held lock — a poll handshake proves its
/// future returned `Poll::Pending` while the write is staged. Only after
/// the older writer's bounded commit does the reader resolve, seeing the
/// freshly committed v1 (never an uncommitted staged value). Whole
/// schedule bounded.
#[tokio::test]
async fn pessimistic_dirty_read_guaranteed_with_pessimistic_writer() {
    let repo = make_repo();
    repo.add_table_for_test(TableConfig::new("t"));
    let tbl = repo.get_table("t").await.unwrap();

    let rid = tbl.insert(&InnerValue::Str("v0".into())).await.unwrap();

    // Older tx: stages v1 through the Pessimistic write path — this takes
    // and HOLDS the Exclusive lock on the row until commit.
    let (mut writer, _gw) = repo.begin_tx(IsolationLevel::Pessimistic).await.unwrap();
    // Younger tx: its read must wait, not observe the staged value.
    let (reader, _gr) = repo.begin_tx(IsolationLevel::Pessimistic).await.unwrap();
    assert!(
        reader.tx_id.0 > writer.tx_id.0,
        "reader must be younger (wound-wait: waits, never wounds)"
    );

    tbl.update_tx(rid, &InnerValue::Str("v1".into()), Some(&mut writer))
        .await
        .unwrap();

    // Poll handshake: prove the reader's `read_one_tx` future is parked on
    // the held Exclusive lock (polled Pending while v1 is still staged).
    let (parked_tx, parked_rx) = oneshot::channel::<()>();
    let mut parked_tx = Some(parked_tx);
    let mut read_fut = Box::pin(tbl.read_one_tx(rid, Some(&reader)));
    let mut read = Box::pin(std::future::poll_fn(|cx| {
        match read_fut.as_mut().poll(cx) {
            Poll::Pending => {
                if let Some(s) = parked_tx.take() {
                    let _ = s.send(());
                }
                Poll::Pending
            }
            ready => ready,
        }
    }));
    let waker = futures::task::noop_waker();
    let mut cx = std::task::Context::from_waker(&waker);
    assert!(
        matches!(read.as_mut().poll(&mut cx), Poll::Pending),
        "the younger reader must park on the older writer's held Exclusive lock, \
         not resolve the staged value"
    );
    bounded("reader parked handshake", parked_rx)
        .await
        .expect("reader dropped the handshake channel");

    // Commit the older writer — this releases the Exclusive lock and
    // publishes v1; only then can the reader resolve.
    bounded("older writer commit", repo.commit_tx(writer))
        .await
        .unwrap();
    let value = bounded("younger reader (unparked after commit)", read.as_mut())
        .await
        .unwrap();
    assert!(
        matches!(value, InnerValue::Str(ref s) if s == "v1"),
        "the reader must resolve only AFTER the writer's commit, seeing committed v1; got {value:?}"
    );
    drop(read);
    drop(read_fut);
    bounded("younger reader commit", repo.commit_tx(reader))
        .await
        .unwrap();
}

/// Pessimistic repeated read with a SAME-LEVEL writer: T1 (older) holds a
/// Shared lock from its first read; the younger Pessimistic writer's
/// Exclusive upgrade must WAIT (wound-wait: younger waits for older), so it
/// cannot stage v1 until T1 has released. T1's second read is therefore
/// snapshot-stable and T2's write lands strictly after — the non-repeatable
/// read cannot materialize between two same-level txs.
///
/// Determinism: T2's conflicting `update_tx` future is wrapped in
/// `std::future::poll_fn` and polled once; on `Poll::Pending` it sends a
/// oneshot signal (proving the Exclusive upgrade is parked on T1's held
/// Shared lock) and returns Pending, then is awaited normally. T1 waits
/// for that signal before its second read. The second read sees v0, T1's
/// commit is bounded, the writer's update completes and commits bounded,
/// and the final committed value is v1. Whole schedule bounded.
#[tokio::test]
async fn pessimistic_repeated_read_guaranteed_with_pessimistic_writer() {
    let repo = make_repo();
    repo.add_table_for_test(TableConfig::new("t"));
    let tbl = repo.get_table("t").await.unwrap();

    let rid = tbl.insert(&InnerValue::Str("v0".into())).await.unwrap();

    // T1 begins FIRST (older — wins wound-wait) and reads (Shared lock).
    let (t1, _g1) = repo.begin_tx(IsolationLevel::Pessimistic).await.unwrap();
    assert!(
        matches!(tbl.read_one_tx(rid, Some(&t1)).await.unwrap(), InnerValue::Str(ref s) if s == "v0")
    );

    // T2 begins SECOND (younger) and tries to write the same row: its
    // Exclusive upgrade parks on T1's Shared lock.
    let (t2, _g2) = repo.begin_tx(IsolationLevel::Pessimistic).await.unwrap();
    assert!(t2.tx_id.0 > t1.tx_id.0, "T2 must be younger");
    let tbl2 = tbl.clone();
    let repo2 = Arc::clone(&repo);
    let (t2_waiting_tx, t2_waiting_rx) = oneshot::channel::<()>();
    let t2_task = tokio::spawn(async move {
        let mut t2 = t2;
        let v1 = InnerValue::Str("v1".into());
        let mut upd = Box::pin(tbl2.update_tx(rid, &v1, Some(&mut t2)));
        let mut signal = Some(t2_waiting_tx);
        let update = std::future::poll_fn(|cx| match upd.as_mut().poll(cx) {
            Poll::Pending => {
                // First Pending poll: the Exclusive upgrade is provably
                // parked on T1's held Shared lock — signal, then wait.
                if let Some(s) = signal.take() {
                    let _ = s.send(());
                }
                Poll::Pending
            }
            ready => ready,
        })
        .await;
        drop(upd);
        drop(v1);
        let commit = bounded("T2 commit", repo2.commit_tx(t2)).await;
        (update, commit)
    });

    // T1 continues only after T2's Exclusive upgrade has PROVABLY polled
    // Pending on T1's held Shared lock.
    bounded("T2 lock-wait handshake", t2_waiting_rx)
        .await
        .expect("T2 dropped the handshake channel");

    // T1's second read: re-entrant Shared (compatible with itself), and T2
    // provably cannot have committed (its Exclusive grant waits on T1).
    assert!(
        matches!(tbl.read_one_tx(rid, Some(&t1)).await.unwrap(), InnerValue::Str(ref s) if s == "v0"),
        "same-level repeated read must be snapshot-stable: the younger writer cannot \
         publish while the older reader holds its lock"
    );

    // T1 commits → releases its locks → T2 proceeds.
    bounded("T1 commit", repo.commit_tx(t1)).await.unwrap();

    let (t2_update, t2_commit) = bounded("T2 writer task", t2_task)
        .await
        .expect("T2 task panicked");
    assert!(
        t2_update.is_ok(),
        "younger writer must proceed once T1 released: {t2_update:?}"
    );
    bounded("T2 commit", async { t2_commit })
        .await
        .expect("younger writer must commit once unblocked");

    // The younger write was serialized AFTER T1's reads.
    assert!(
        matches!(tbl.get(rid).await.unwrap(), InnerValue::Str(ref s) if s == "v1"),
        "T2's write must land after T1 released, not be lost"
    );
}

/// Pessimistic cross-row read skew with a SAME-LEVEL writer: T1 (older)
/// reads row A; the younger Pessimistic writer stages row B, then blocks on
/// A's Exclusive upgrade. When T1 reads B, B is held Exclusive by the
/// YOUNGER T2 — wound-wait lets the older reader WOUND T2 (whose update on
/// A aborts with the exact wound-wait `DbError::Conflict`), so T2 never
/// commits and T1's read of B sees the committed b0. The skew cannot
/// materialize; the blocked writer is the sacrificed side.
///
/// Determinism: two handshakes. First, T2's B update returns (Exclusive on
/// B registered) and signals. Second, T2's conflicting A `update_tx` future
/// is wrapped in `std::future::poll_fn` and polled once; on `Poll::Pending`
/// it sends a oneshot signal (proving the A upgrade is parked on T1's held
/// Shared lock) and returns Pending, then is awaited normally. Only then
/// does T1 read B. Whole schedule bounded.
#[tokio::test]
async fn pessimistic_cross_row_read_skew_prevented_with_pessimistic_writer() {
    let repo = make_repo();
    repo.add_table_for_test(TableConfig::new("t"));
    let tbl = repo.get_table("t").await.unwrap();

    let rid_a = tbl.insert(&InnerValue::Str("a0".into())).await.unwrap();
    let rid_b = tbl.insert(&InnerValue::Str("b0".into())).await.unwrap();

    // T1 (older) reads A (Shared lock on A).
    let (t1, _g1) = repo.begin_tx(IsolationLevel::Pessimistic).await.unwrap();
    assert!(
        matches!(tbl.read_one_tx(rid_a, Some(&t1)).await.unwrap(), InnerValue::Str(ref s) if s == "a0")
    );

    // T2 (younger): update B first (Exclusive on B, no contention), signal,
    // then attempt A — which parks on T1's Shared lock.
    let (t2, _g2) = repo.begin_tx(IsolationLevel::Pessimistic).await.unwrap();
    assert!(t2.tx_id.0 > t1.tx_id.0, "T2 must be younger");
    let tbl2 = tbl.clone();
    let (b_done_tx, b_done_rx) = oneshot::channel::<()>();
    let (a_waiting_tx, a_waiting_rx) = oneshot::channel::<()>();
    let t2_task = tokio::spawn(async move {
        let mut t2 = t2;
        let b = tbl2
            .update_tx(rid_b, &InnerValue::Str("b1".into()), Some(&mut t2))
            .await;
        assert!(
            b.is_ok(),
            "T2's B update (no contention) must succeed: {b:?}"
        );
        let _ = b_done_tx.send(());
        // Parks: T1 holds Shared on A and is strictly older.
        let a1 = InnerValue::Str("a1".into());
        let mut upd = Box::pin(tbl2.update_tx(rid_a, &a1, Some(&mut t2)));
        let mut signal = Some(a_waiting_tx);
        std::future::poll_fn(|cx| match upd.as_mut().poll(cx) {
            Poll::Pending => {
                // First Pending poll: the conflicting A upgrade is provably
                // parked on T1's held Shared lock — signal, then wait.
                if let Some(s) = signal.take() {
                    let _ = s.send(());
                }
                Poll::Pending
            }
            ready => ready,
        })
        .await
    });

    // Handshake 1: T2's B write is staged and its Exclusive lock on B is
    // registered before anything else.
    bounded("T2 B-staged handshake", b_done_rx)
        .await
        .expect("T2 dropped the B channel");
    // Handshake 2: T2's conflicting A upgrade has PROVABLY polled Pending
    // on T1's held Shared lock before T1 touches B.
    bounded("T2 A lock-wait handshake", a_waiting_rx)
        .await
        .expect("T2 dropped the A channel");

    // T1 reads B: B is held Exclusive by the YOUNGER T2 → wound-wait wounds
    // T2 (which is parked on A / will hit its wounded check) and grants T1.
    let read_b = bounded("T1 read B", tbl.read_one_tx(rid_b, Some(&t1)))
        .await
        .unwrap();
    assert!(
        matches!(read_b, InnerValue::Str(ref s) if s == "b0"),
        "the wounded writer never committed, so T1 must see committed b0; got {read_b:?}"
    );

    // The blocked writer's conflicting update aborted on the wound.
    let t2_a = bounded("T2 writer task", t2_task)
        .await
        .expect("T2 task panicked");
    assert!(
        matches!(&t2_a, Err(DbError::Conflict(msg)) if msg.contains("wounded")),
        "T2's blocked update must abort with the exact wound-wait Conflict; got {t2_a:?}"
    );

    // T1 commits cleanly; B is still b0 (T2's staged b1 never published).
    bounded("T1 commit", repo.commit_tx(t1)).await.unwrap();
    assert!(
        matches!(tbl.get(rid_b).await.unwrap(), InnerValue::Str(ref s) if s == "b0"),
        "the wounded writer's staged value must not be visible"
    );
}

/// Pessimistic phantom with a SAME-LEVEL writer: T1 locks the EXISTING
/// matching rows through the real Pessimistic QUERY read path
/// (`TableManager::read_tx` — for Pessimistic txs it runs `lock_query_reads`,
/// acquiring a real Shared lock per MATCHING row before reading; lock
/// ownership is asserted via `TxContext.locked_keys`). The younger
/// Pessimistic writer's `insert_tx` takes an Exclusive lock on its NEW key
/// only, so nothing blocks it and it commits. T1's re-query sees the
/// phantom — per-key locks cannot see keys that did not exist at scan time.
/// Whole schedule bounded.
#[tokio::test]
async fn pessimistic_phantom_allowed_with_pessimistic_writer() {
    async fn tagged_row(tbl: &TableManager, tag: &str) -> InnerValue {
        let interner = tbl.interner().get().await.unwrap();
        let mut map = new_map();
        map.insert(
            interner.touch_ind("tag").unwrap().into_key(),
            InnerValue::Str(tag.into()),
        );
        tbl.interner().persist().await.unwrap();
        InnerValue::Map(map)
    }

    let repo = make_repo();
    repo.add_table_for_test(TableConfig::new("t"));
    let tbl = repo.get_table("t").await.unwrap();

    let seed_a = tbl.insert(&tagged_row(&tbl, "yes").await).await.unwrap();
    let seed_b = tbl.insert(&tagged_row(&tbl, "yes").await).await.unwrap();
    // A non-matching row: proves the query locks only MATCHING rows.
    let other = tbl.insert(&tagged_row(&tbl, "no").await).await.unwrap();

    let interner = tbl.interner().get().await.unwrap();
    let tag_id = match interner.touch_ind("tag").unwrap() {
        TouchInd::Exists(k) | TouchInd::New(k) => k.id(),
    };
    let dict = LocalFieldDictionary::from_pairs([("tag", FieldId::new(tag_id).unwrap())]).unwrap();
    let refs = new_map();
    let ctx = FilterContext::new(interner, &refs);
    let query = Query::from("t")
        .build()
        .unwrap()
        .filter(filter::eq(&dict, "tag", "yes").unwrap());

    // T1 (Pessimistic) locks the matching rows via the query read path
    // (Shared per matching key), then holds them for the whole schedule.
    let (t1, _g1) = repo.begin_tx(IsolationLevel::Pessimistic).await.unwrap();
    let first = bounded("T1 first query", tbl.read_tx(&query, &ctx, Some(&t1)))
        .await
        .unwrap();
    assert_eq!(first.records.len(), 2);
    let is_locked = |rid: &RecordId| {
        t1.locked_keys
            .read_sync(
                &(tbl.table_token(), RecordKey::from_slice(rid.as_bytes())),
                |_, _| (),
            )
            .is_some()
    };
    assert!(is_locked(&seed_a), "query read must lock matching row A");
    assert!(is_locked(&seed_b), "query read must lock matching row B");
    assert!(
        !is_locked(&other),
        "query read must NOT lock non-matching rows"
    );

    // T2 (Pessimistic) inserts a MATCHING phantom row through the tx write
    // path (Exclusive on the NEW key only — no conflict with T1's locks) and
    // commits.
    let (mut t2, _g2) = repo.begin_tx(IsolationLevel::Pessimistic).await.unwrap();
    let _phantom = tbl
        .insert_tx(&tagged_row(&tbl, "yes").await, Some(&mut t2))
        .await
        .unwrap();
    bounded("T2 commit", repo.commit_tx(t2))
        .await
        .expect("the same-level phantom insert must commit (new key, no conflict)");

    // The phantom appears in T1's re-query: the anomaly is allowed.
    let second = bounded("T1 re-query", tbl.read_tx(&query, &ctx, Some(&t1)))
        .await
        .unwrap();
    assert_eq!(
        second.records.len(),
        3,
        "the committed phantom insert must appear in the re-query"
    );
    assert!(
        second
            .records
            .iter()
            .all(|r| r.get_value_str("tag") == Some("yes")),
        "the re-query must still match the filter (and now contain the phantom)"
    );
    bounded("T1 commit", repo.commit_tx(t1)).await.unwrap();
}

/// Pessimistic wound-wait handshake: proves the YOUNGER writer is a
/// REGISTERED Shared lock holder with its conflicting `update_tx` provably
/// parked on the older tx's held Shared lock BEFORE the older tx upgrades
/// its own Shared lock to Exclusive. Determinism: T2's task first takes its
/// own Shared lock (an instant grant — Shared+Shared is compatible), then
/// its conflicting `update_tx` (Exclusive upgrade) is wrapped in a
/// `poll_fn` that signals a oneshot on the FIRST `Poll::Pending` — proving
/// the upgrade has provably parked on T1's held Shared lock — and only then
/// does the older tx upgrade its own Shared lock to Exclusive. The upgrade
/// wounds exactly the registered younger holder, whose blocked update
/// aborts with the exact wound-wait `DbError::Conflict`.
/// Whole schedule bounded.
#[tokio::test]
async fn pessimistic_wound_wait_older_upgrade_wounds_registered_younger_writer() {
    let repo = make_repo();
    repo.add_table_for_test(TableConfig::new("t"));
    let tbl = repo.get_table("t").await.unwrap();

    let rid = tbl.insert(&InnerValue::Str("v0".into())).await.unwrap();

    // T1 (older) holds Shared from its first read.
    let (t1, _g1) = repo.begin_tx(IsolationLevel::Pessimistic).await.unwrap();
    assert!(
        matches!(tbl.read_one_tx(rid, Some(&t1)).await.unwrap(), InnerValue::Str(ref s) if s == "v0")
    );

    // T2 (younger): take Shared (instant grant — Shared+Shared is
    // compatible), then attempt the Exclusive upgrade. Determinism: the
    // update future is wrapped in `std::future::poll_fn`; on the first
    // `Poll::Pending` it signals the oneshot (proving the Exclusive upgrade
    // is parked on T1's held Shared lock, so T2 is a registered holder) and
    // returns Pending, then is awaited normally — the wound arrives while
    // the upgrade is parked or at its pre-wait wounded checkpoint, both the
    // wound-wait abort path asserted below.
    let (t2, _g2) = repo.begin_tx(IsolationLevel::Pessimistic).await.unwrap();
    assert!(t2.tx_id.0 > t1.tx_id.0, "T2 must be younger");
    let tbl2 = tbl.clone();
    let (t2_parked_tx, t2_parked_rx) = oneshot::channel::<()>();
    let t2_task = tokio::spawn(async move {
        let mut t2 = t2;
        let pre_read = tbl2.read_one_tx(rid, Some(&t2)).await;
        assert!(
            matches!(pre_read, Ok(InnerValue::Str(ref s)) if s == "v0"),
            "T2's pre-read (Shared grant) must succeed: {pre_read:?}"
        );
        let v1 = InnerValue::Str("v1".into());
        let mut upd = Box::pin(tbl2.update_tx(rid, &v1, Some(&mut t2)));
        let mut signal = Some(t2_parked_tx);
        std::future::poll_fn(|cx| match upd.as_mut().poll(cx) {
            Poll::Pending => {
                // First Pending poll: the Exclusive upgrade is provably
                // parked on T1's held Shared lock — signal, then wait for
                // the wound.
                if let Some(s) = signal.take() {
                    let _ = s.send(());
                }
                Poll::Pending
            }
            ready => ready,
        })
        .await
    });

    // Proceed only after T2's upgrade has PROVABLY polled Pending on T1's
    // held Shared lock.
    bounded("T2 park handshake", t2_parked_rx)
        .await
        .expect("T2 dropped the handshake channel");

    // T1 (older) upgrades Shared→Exclusive: the registered younger holder
    // T2 is wounded and removed, T1 proceeds.
    let mut t1 = t1;
    bounded(
        "T1 upgrade write",
        tbl.update_tx(rid, &InnerValue::Str("y1".into()), Some(&mut t1)),
    )
    .await
    .expect("T1's upgrade must not hang — wound-wait must resolve the younger holder");

    // The wounded writer's update aborted with the exact wound error.
    let t2_update = bounded("T2 writer task", t2_task)
        .await
        .expect("T2 task panicked");
    assert!(
        matches!(&t2_update, Err(DbError::Conflict(msg)) if msg.contains("wounded")),
        "the registered younger writer must abort with the exact wound-wait Conflict; \
         got {t2_update:?}"
    );

    // T1's write is the sole survivor.
    let t1_out = bounded("T1 commit", repo.commit_tx(t1)).await.unwrap();
    assert!(t1_out.commit_version > t1_out.snapshot_version);
    assert!(
        matches!(tbl.get(rid).await.unwrap(), InnerValue::Str(ref s) if s == "y1"),
        "the older tx's upgraded write must be the committed value"
    );
}
