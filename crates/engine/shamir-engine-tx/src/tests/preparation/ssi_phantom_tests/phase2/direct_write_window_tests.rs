//! #2822 — a direct write W, a Serializable transaction T that misses it and a
//! second one T2. The cycle T -> W -> T2 -> T needs T2 to see W while T commits
//! without having found W's footprint. Each test attacks one interval of W.

use std::sync::Arc;
use std::time::Duration;

use shamir_engine_table::DirectWritePostingsPauseHook;
use shamir_query_types::batch::{VisibilityState, VisibilityWait};
use shamir_storage::error::{DbError, DbResult};
use shamir_tx::predicate_set::PredicateDep;
use shamir_tx::{IsolationLevel, SnapshotGuard, TxContext};
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;
use tokio::task::JoinHandle;

use crate::repo::RepoInstance;
use crate::table::table_manager::table_token_for;
use crate::table::{TableConfig, TableManager};
use crate::tx::{CommitError, TxOutcome};

use super::super::helpers::make_repo;

const NO_WAIT: VisibilityWait = VisibilityWait::Bounded { timeout_ms: 0 };

fn text(value: &str) -> InnerValue {
    InnerValue::Str(value.into())
}

async fn fixture() -> (RepoInstance, TableManager) {
    let repo = make_repo();
    repo.add_table_for_test(TableConfig::new("t"));
    let table = repo.get_table("t").await.unwrap();
    table.insert(&text("seed")).await.unwrap();
    (repo, table)
}

/// A Serializable transaction that has scanned the table and staged a row.
async fn scanner(
    repo: &RepoInstance,
    table: &TableManager,
) -> (TxContext, SnapshotGuard, RecordId) {
    let (mut tx, pin) = repo.begin_tx(IsolationLevel::Serializable).await.unwrap();
    tx.record_predicate_shared(PredicateDep::TableScan {
        table_token: table_token_for("t"),
    });
    let own = table.insert_tx(&text("own"), Some(&mut tx)).await.unwrap();
    (tx, pin, own)
}

/// A new id whose row lock is not that of `other`: two rows can share one, and
/// a commit of `other` would wait for the parked write of the new one.
fn apart_from(table: &TableManager, other: RecordId) -> RecordId {
    loop {
        let id = RecordId::new();
        let rows = [other.to_bytes(), id.to_bytes()];
        let locks = table.row_commit_locks();
        if locks.of_rows(rows.iter().map(|row| row.as_ref())).len() == 2 {
            return id;
        }
    }
}

/// Start the direct write of row `id` and stop it with the row durable and
/// footprint, postings and publication still to come.
async fn parked_direct_write(
    table: &TableManager,
    id: RecordId,
) -> (
    Arc<DirectWritePostingsPauseHook>,
    JoinHandle<DbResult<bool>>,
) {
    let hook = Arc::new(DirectWritePostingsPauseHook::default());
    table.set_direct_write_postings_pause_hook(Some(Arc::clone(&hook)));
    let writer = table.clone();
    let write = tokio::spawn(async move { writer.set(id, &text("direct")).await });
    hook.wait_until_parked().await;
    table.set_direct_write_postings_pause_hook(None);
    (hook, write)
}

fn assert_phantom(result: Result<TxOutcome, CommitError>, why: &str) {
    match result {
        Err(CommitError::PhantomConflict { dep }) => {
            assert!(dep.contains("TableScan"), "{why}: {dep}");
        }
        Ok(outcome) => panic!("{why}: committed at {}", outcome.commit_version),
        Err(error) => panic!("{why}: {error}"),
    }
}

/// T2 opens and T commits while W stands between its two halves.
///
/// Old order (version, then postings, then footprint): W was already visible
/// here and had no footprint. T2 read it, missed T and committed; T found no
/// record and committed too: the cycle was complete. Now W is visible to
/// nobody until its footprint exists, so T may go before it.
///
/// T2 reads only the row of T: a read of W would refuse it for W alone.
#[tokio::test]
async fn a_direct_write_between_its_halves_is_seen_by_nobody() {
    let (repo, table) = fixture().await;
    let (t, _t_pin, own) = scanner(&repo, &table).await;
    let direct = apart_from(&table, own);
    let (hook, write) = parked_direct_write(&table, direct).await;

    let (observer, _observer_pin) = repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();
    assert!(
        matches!(
            table.read_one_tx(direct, Some(&observer)).await,
            Err(DbError::NotFound(_))
        ),
        "W must not be visible before its footprint"
    );
    let (t2, _t2_pin) = repo.begin_tx(IsolationLevel::Serializable).await.unwrap();
    assert!(matches!(
        table.read_one_tx(own, Some(&t2)).await,
        Err(DbError::NotFound(_))
    ));
    // W holds the visible floor below T: do not wait for it.
    repo.commit_tx_with_options(t, NO_WAIT)
        .await
        .expect("nobody has seen W, so T goes before it");
    // T2 missed T as well; it validates after T and must not follow it.
    match repo.commit_tx_with_options(t2, NO_WAIT).await {
        Err(CommitError::SsiConflict { key }) => {
            assert_eq!(key, own.to_bytes(), "T2 must fall because of T");
        }
        Ok(outcome) => panic!("T2 committed at {}", outcome.commit_version),
        Err(error) => panic!("T2: {error}"),
    }

    hook.release();
    assert!(write.await.unwrap().unwrap(), "the set created the row");
    let (later, _pin) = repo.begin_tx(IsolationLevel::Serializable).await.unwrap();
    assert_eq!(
        table.read_one_tx(direct, Some(&later)).await.unwrap(),
        text("direct")
    );
    assert_eq!(
        table.read_one_tx(own, Some(&later)).await.unwrap(),
        text("own")
    );
}

/// The same three, but W finishes before T validates: T2 sees W, misses T and
/// commits first, so T must not commit behind it.
///
/// Old order: the same outcome once the write had returned, a cycle while it
/// was still installing its postings.
#[tokio::test]
async fn a_reader_of_the_direct_write_leaves_no_room_for_the_earlier_scan() {
    let (repo, table) = fixture().await;
    let (t, _t_pin, own) = scanner(&repo, &table).await;
    let direct = RecordId::new();
    let (hook, write) = parked_direct_write(&table, direct).await;
    hook.release();
    assert!(write.await.unwrap().unwrap());

    let (t2, _t2_pin) = repo.begin_tx(IsolationLevel::Serializable).await.unwrap();
    assert_eq!(
        table.read_one_tx(direct, Some(&t2)).await.unwrap(),
        text("direct")
    );
    assert!(matches!(
        table.read_one_tx(own, Some(&t2)).await,
        Err(DbError::NotFound(_))
    ));
    repo.commit_tx(t2).await.expect("T2 has no conflict");
    assert_phantom(repo.commit_tx(t).await, "T missed W, which T2 has seen");
}

/// W is complete, but a lower version holds the visible floor below it. T opens
/// there, so it misses W although W was written with no Serializable
/// transaction open.
///
/// Before: W skipped its footprint because the count of open Serializable
/// snapshots was zero, and T committed behind T2.
#[tokio::test]
async fn a_transaction_opened_below_a_finished_direct_write_finds_its_footprint() {
    let (repo, table) = fixture().await;
    let gate = repo.tx_gate().await.unwrap();
    let lower = gate.assign_next_version_guarded();
    assert_eq!(gate.active_serializable_count(), 0);
    let direct = RecordId::new();
    let receipt = table
        .set_with_receipt(direct, &text("direct"), NO_WAIT)
        .await
        .unwrap();
    assert!(matches!(
        receipt.visibility,
        VisibilityState::Pending { .. }
    ));

    let (t, _t_pin, own) = scanner(&repo, &table).await;
    assert!(t.snapshot_version < receipt.commit_version.unwrap());

    drop(lower);
    let (t2, _t2_pin) = repo.begin_tx(IsolationLevel::Serializable).await.unwrap();
    assert_eq!(
        table.read_one_tx(direct, Some(&t2)).await.unwrap(),
        text("direct")
    );
    assert!(matches!(
        table.read_one_tx(own, Some(&t2)).await,
        Err(DbError::NotFound(_))
    ));
    repo.commit_tx(t2).await.expect("T2 has no conflict");
    assert_phantom(repo.commit_tx(t).await, "T opened below W and missed it");
}

/// The caller of T leaves while T waits for the commit lock, and takes the
/// guard of its snapshot along. T goes on alone; W is written and settled
/// before T validates.
///
/// Red while only the caller held the snapshot: W dropped its footprint as one
/// nobody could ask for, T found no record and committed.
#[tokio::test]
async fn a_commit_without_its_caller_still_finds_the_footprint() {
    let (repo, table) = fixture().await;
    let gate = repo.tx_gate().await.unwrap();
    let (t, t_pin, own) = scanner(&repo, &table).await;

    let serial = gate.commit_lock().await;
    let committer = repo.clone();
    let caller = tokio::spawn(async move {
        let _pin = t_pin;
        committer.commit_tx(t).await
    });
    // The commit counts as running once it no longer needs its caller.
    tokio::time::timeout(Duration::from_secs(30), async {
        while repo.quiesce_commits(Duration::ZERO).await.is_ok() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the commit did not reach the commit lock within 30 s");
    caller.abort();
    assert!(caller.await.unwrap_err().is_cancelled());

    table.insert(&text("direct")).await.unwrap();
    assert_eq!(gate.commit_log_len(), 1, "T still needs the footprint");
    drop(serial);
    repo.quiesce_commits(Duration::from_secs(30)).await.unwrap();
    assert!(
        matches!(table.get(own).await, Err(DbError::NotFound(_))),
        "T missed W and must not commit behind it"
    );
}
