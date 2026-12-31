//! #2836 — a later write of a row whose last commit broke off after its WAL
//! frame. The drain applies that commit by hand here, the fixture has no
//! background pass.

use std::sync::atomic::Ordering;
use std::sync::Arc;

use shamir_query_types::batch::VisibilityWait;
use shamir_tx::{CancelHandle, IsolationLevel, SnapshotGuard, TxContext, WaitState};
use shamir_types::types::record_id::RecordId;

use super::orphan_beside_build_tests::{row, within, Build};
use super::post_wal_orphan_ordering_tests::{fixture, panic_post_wal};
use crate::repo::RepoInstance;
use crate::table::table_manager::table_token_for;
use crate::table::TableManager;
use crate::tx::commit::TxError;
use crate::tx::commit_phases::{
    FAIL_PHASE_5A_TABLE_TOKEN, FAIL_PHASE_5A_TX_ID, FAIL_PHASE_5C_TX_ID,
};
use crate::tx::materialize::{
    PreVisibilityPublishHook, TEST_PRE_MATERIALIZE_REPO, TEST_PRE_VISIBILITY_PUBLISH_HOOK,
};

const NO_WAIT: VisibilityWait = VisibilityWait::Bounded { timeout_ms: 0 };
const INDEXES: [Build; 2] = [Build::Regular, Build::Sorted];

#[derive(Clone, Copy, Debug)]
enum Later {
    Set,
    Delete,
    Commit,
}

/// A transaction that gives the row `n`, not committed yet.
async fn update(
    repo: &RepoInstance,
    table: &TableManager,
    id: RecordId,
    n: i64,
) -> (TxContext, SnapshotGuard) {
    let (mut tx, pin) = repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();
    let value = row(table, n).await;
    assert!(table.update_tx(id, &value, Some(&mut tx)).await.unwrap());
    (tx, pin)
}

/// The later write waits until the drain has applied the commit, so it knows
/// the entries to remove. A write of another row does not wait.
///
/// Red while no write looked for such a commit: it removed the entry of 1, and
/// the drain wrote that of 2, which stayed beside the one of 3.
#[tokio::test]
async fn a_later_write_of_the_row_leaves_only_its_own_entry() {
    let (repo, hook) = fixture("later_write_after_orphan").await;
    TEST_PRE_MATERIALIZE_REPO
        .set(repo.name().to_owned())
        .unwrap();
    let table = repo.get_table("a").await.unwrap();
    let gate = repo.tx_gate().await.unwrap();
    let id = table.insert(&row(&table, 1).await).await.unwrap();
    let other = table.insert(&row(&table, 100).await).await.unwrap();
    table.interner().persist().await.unwrap();
    for index in INDEXES {
        index.create(&table).await.unwrap();
    }

    for later in [Later::Set, Later::Commit, Later::Delete] {
        table.set(id, &row(&table, 1).await).await.unwrap();
        let (broken_off, _pin) = update(&repo, &table, id, 2).await;
        let version = within("orphan", panic_post_wal(&repo, &hook, broken_off)).await;
        assert_eq!(table.get(id).await.unwrap(), row(&table, 1).await);

        let (beside, _pin) = update(&repo, &table, other, 101).await;
        within("another row", repo.commit_tx_with_options(beside, NO_WAIT))
            .await
            .unwrap();
        let value = row(&table, 102).await;
        let written = within(
            "another row",
            table.set_with_receipt(other, &value, NO_WAIT),
        )
        .await
        .unwrap();
        assert!(!written.value, "the other row was there");
        assert_eq!(
            gate.unreplayed_commit(),
            Some(version),
            "nobody has drained"
        );

        let (writer, owner) = (table.clone(), repo.clone());
        let (staged, _pin) = update(&repo, &table, id, 3).await;
        let value = row(&table, 3).await;
        let write = tokio::spawn(async move {
            match later {
                Later::Set => assert!(!writer.set(id, &value).await.unwrap()),
                Later::Delete => assert!(writer.delete(id).await.unwrap()),
                Later::Commit => drop(owner.commit_tx(staged).await.unwrap()),
            }
        });
        within("the later write neither waited nor ended", async {
            // Red: it waits too, for its visibility.
            while !write.is_finished() && gate.completion().waiter_count() == 0 {
                tokio::task::yield_now().await;
            }
        })
        .await;
        within("drain", repo.drainer().drain_all(&repo.core))
            .await
            .unwrap();
        within("the later write", write).await.unwrap();

        for index in INDEXES {
            for gone in [1, 2] {
                assert!(
                    index.posted(&table, gone).await.is_empty(),
                    "{later:?} {index:?}: {gone}"
                );
            }
            let expected = match later {
                Later::Delete => Vec::new(),
                Later::Set | Later::Commit => vec![id],
            };
            assert_eq!(
                index.posted(&table, 3).await,
                expected,
                "{later:?} {index:?}"
            );
        }
    }
    let report = table.verify().await.unwrap();
    assert!(report.is_healthy(), "{report:?}");
}

/// A request that is given up while it waits leaves nothing behind. One that
/// has committed before can no longer be cancelled, only abandoned.
///
/// Red while the wait listened to the cancellation alone: with the client gone
/// or the server stopping, the second one waited for the drain.
#[tokio::test]
async fn a_commit_that_waits_for_the_row_can_be_given_up() {
    let (repo, hook) = fixture("cancelled_after_orphan").await;
    TEST_PRE_MATERIALIZE_REPO
        .set(repo.name().to_owned())
        .unwrap();
    let table = repo.get_table("a").await.unwrap();
    let gate = repo.tx_gate().await.unwrap();
    let id = table.insert(&row(&table, 1).await).await.unwrap();
    let (broken_off, _pin) = update(&repo, &table, id, 2).await;
    let version = within("orphan", panic_post_wal(&repo, &hook, broken_off)).await;

    for has_committed in [false, true] {
        let (mut later, _pin) = update(&repo, &table, id, 3).await;
        let request = Arc::new(CancelHandle::default());
        assert!(!has_committed || request.try_commit());
        later.set_cancel_handle(Some(Arc::clone(&request)));
        let owner = repo.clone();
        let commit = tokio::spawn(async move { owner.commit_tx(later).await });
        within("the commit neither waited nor ended", async {
            while !commit.is_finished() && request.waiting() != WaitState::Lock {
                tokio::task::yield_now().await;
            }
        })
        .await;
        if has_committed {
            assert!(request.try_cancel().is_err());
            request.abandon();
        } else {
            request.try_cancel().unwrap();
        }
        let refused = within("commit", commit).await.unwrap();
        assert!(
            matches!(refused, Err(TxError::Cancelled)),
            "{has_committed}"
        );
        assert_eq!(gate.version_allocation_high_water_mark(), version);
    }

    within("drain", repo.drainer().drain_all(&repo.core))
        .await
        .unwrap();
    assert_eq!(table.get(id).await.unwrap(), row(&table, 2).await);
}

/// The data or the index entries of a commit cannot be written, and the drain
/// has to do it. Whoever gets the row after the commit finds it named.
///
/// Red while such a commit gave its locks back first and registered later.
#[tokio::test]
async fn a_failed_commit_keeps_its_row_until_it_is_known_as_broken_off() {
    let (repo, _) = fixture("failed_commit_keeps_row").await;
    let hook = Arc::new(PreVisibilityPublishHook::new());
    TEST_PRE_VISIBILITY_PUBLISH_HOOK
        .set(Arc::clone(&hook))
        .unwrap();
    let table = repo.get_table("a").await.unwrap();
    let gate = repo.tx_gate().await.unwrap();
    hook.armed.store(false, Ordering::Release);
    let id = table.insert(&row(&table, 1).await).await.unwrap();
    table.interner().persist().await.unwrap();
    Build::Sorted.create(&table).await.unwrap();
    let locks = table.row_commit_locks();
    let lock = locks.of_rows([id.as_bytes().as_slice()].into_iter());

    for data_fails in [true, false] {
        let (tx, _pin) = update(&repo, &table, id, 2).await;
        if data_fails {
            FAIL_PHASE_5A_TABLE_TOKEN.store(table_token_for("a"), Ordering::SeqCst);
            FAIL_PHASE_5A_TX_ID.store(tx.tx_id.0, Ordering::SeqCst);
        } else {
            FAIL_PHASE_5C_TX_ID.store(tx.tx_id.0, Ordering::SeqCst);
        }
        hook.armed.store(true, Ordering::Release);
        let owner = repo.clone();
        let commit = tokio::spawn(async move { owner.commit_tx(tx).await });
        within("the hook", hook.reached.notified()).await;
        for register in [
            &FAIL_PHASE_5A_TABLE_TOKEN,
            &FAIL_PHASE_5A_TX_ID,
            &FAIL_PHASE_5C_TX_ID,
        ] {
            register.store(0, Ordering::SeqCst);
        }
        assert_eq!(gate.unreplayed_commit(), None);
        assert!(lock[0].try_lock().is_err(), "data_fails: {data_fails}");

        hook.resume.notify_one();
        let held = within("the row", lock[0].lock()).await;
        assert!(
            gate.unreplayed_commit().is_some(),
            "data_fails: {data_fails}"
        );
        drop(held);
        within("drain", repo.drainer().drain_all(&repo.core))
            .await
            .unwrap();
        within("commit", commit).await.unwrap().unwrap();
        assert_eq!(table.get(id).await.unwrap(), row(&table, 2).await);
        table.set(id, &row(&table, 1).await).await.unwrap();
    }
}
