//! #2836 — a direct write and the commit of a transaction on one row. Both hold
//! the lock of the row from the read of the old value to the last index entry.

use std::pin::pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::task::Poll;
use std::time::Duration;

use futures::poll;
use shamir_engine_table::DirectWritePostingsPauseHook;
use shamir_query_types::batch::VisibilityWait;
use shamir_storage::storage_in_memory::InMemoryRepo;
use shamir_tx::{CancelHandle, IsolationLevel, WaitState};
use shamir_types::types::common::new_map;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;
use tokio::sync::Notify;

use crate::repo::{BoxRepo, RepoInstance};
use crate::table::{TableConfig, TableManager};
use crate::tx::pre_commit::{PostPrelockPreMaterializeHook, TEST_POST_CLAIM_PRE_VERSION_HOOK};

async fn within<T>(what: &str, work: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(30), work)
        .await
        .unwrap_or_else(|_| panic!("{what}: not within 30 s"))
}

/// A table with a regular index on `n`.
struct Numbers {
    repo: RepoInstance,
    table: TableManager,
    index: u64,
}

impl Numbers {
    async fn new() -> Self {
        let repo = RepoInstance::new(
            "direct_write_row".into(),
            BoxRepo::InMemory(Arc::new(InMemoryRepo::new())),
            vec![TableConfig::new("t")],
        );
        let table = repo.get_table("t").await.unwrap();
        let interner = table.interner().get().await.unwrap();
        interner.touch_ind("n").unwrap();
        table.interner().persist().await.unwrap();
        table.create_index("by_n", &["n"]).await.unwrap();
        let index = interner.touch_ind("by_n").unwrap().into_key().id();
        Self { repo, table, index }
    }

    async fn row(&self, n: i64) -> InnerValue {
        let interner = self.table.interner().get().await.unwrap();
        let mut row = new_map();
        row.insert(
            interner.touch_ind("n").unwrap().into_key(),
            InnerValue::Int(n),
        );
        InnerValue::Map(row)
    }

    async fn posted(&self, n: i64) -> Vec<RecordId> {
        self.table
            .index_manager_ref()
            .lookup_by_index(self.index, &[InnerValue::Int(n)])
            .await
            .unwrap()
            .map_or_else(Vec::new, |rows| rows.to_vec())
    }
}

/// A direct set has stored its row and not its entries yet when a transaction
/// overwrites the row.
///
/// Red without the lock of the row in the direct set: the commit read the row
/// of the set and took its entry away before it was there; the set wrote it
/// afterwards, and the index had the row under 20 and 30.
///
/// `under_ddl`: the commit finds the barrier of a DDL and holds the whole
/// table, but the set began before it. Red while the commit took no row locks
/// of a table it held whole.
#[tokio::test]
async fn a_commit_waits_for_the_entries_of_a_direct_set() {
    for under_ddl in [false, true] {
        let numbers = Numbers::new().await;
        let (repo, table) = (&numbers.repo, &numbers.table);
        let id = table.insert(&numbers.row(10).await).await.unwrap();

        let hook = Arc::new(DirectWritePostingsPauseHook::default());
        table.set_direct_write_postings_pause_hook(Some(Arc::clone(&hook)));
        let (writer, row) = (table.clone(), numbers.row(20).await);
        let set = tokio::spawn(async move { writer.set(id, &row).await });
        hook.wait_until_parked().await;
        table.set_direct_write_postings_pause_hook(None);

        table.set_schema_activation_barrier(under_ddl);
        let (mut tx, _pin) = repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();
        let row = numbers.row(30).await;
        assert!(table.update_tx(id, &row, Some(&mut tx)).await.unwrap());
        let cancel = Arc::new(CancelHandle::default());
        tx.set_cancel_handle(Some(Arc::clone(&cancel)));
        let owner = repo.clone();
        let commit = tokio::spawn(async move {
            let no_wait = VisibilityWait::Bounded { timeout_ms: 0 };
            owner.commit_tx_with_options(tx, no_wait).await
        });
        within("the commit neither waited nor ended", async {
            while !commit.is_finished() && cancel.waiting() != WaitState::Lock {
                tokio::task::yield_now().await;
            }
        })
        .await;

        hook.release();
        assert!(!within("set", set).await.unwrap().unwrap());
        within("commit", commit).await.unwrap().unwrap();
        table.set_schema_activation_barrier(false);
        assert_eq!(table.get(id).await.unwrap(), numbers.row(30).await);
        assert_eq!(numbers.posted(30).await, [id], "under_ddl: {under_ddl}");
        for gone in [10, 20] {
            assert!(
                numbers.posted(gone).await.is_empty(),
                "under_ddl: {under_ddl}, {gone}"
            );
        }
    }
}

/// A Serializable transaction has read its row, passed the validation and taken
/// the row, and has no version yet. A direct set of the row comes now.
///
/// Red without the lock of the row in the direct set: the set got the version
/// below the one the transaction took next and was overwritten by a value that
/// was made from the row before it, though both had succeeded. Now it waits and
/// comes after the transaction.
#[tokio::test]
async fn a_direct_set_does_not_slip_between_claim_and_version() {
    let numbers = Numbers::new().await;
    let (repo, table) = (&numbers.repo, &numbers.table);
    let id = table.insert(&numbers.row(10).await).await.unwrap();

    let (mut tx, _pin) = repo.begin_tx(IsolationLevel::Serializable).await.unwrap();
    assert_eq!(
        table.read_one_tx(id, Some(&tx)).await.unwrap(),
        numbers.row(10).await
    );
    let row = numbers.row(11).await;
    assert!(table.update_tx(id, &row, Some(&mut tx)).await.unwrap());
    let hook = Arc::new(PostPrelockPreMaterializeHook {
        reached: AtomicUsize::new(0),
        resume: Notify::new(),
        armed: AtomicBool::new(true),
    });
    TEST_POST_CLAIM_PRE_VERSION_HOOK
        .set(Arc::clone(&hook))
        .expect("one hook per test process");
    let owner = repo.clone();
    let commit = tokio::spawn(async move { owner.commit_tx(tx).await });
    within("the commit did not take its row", async {
        while hook.reached.load(Ordering::SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await;

    let row = numbers.row(20).await;
    let mut set = pin!(table.set(id, &row));
    // Red: it ends here.
    let early = poll!(set.as_mut());
    hook.resume.notify_one();
    within("commit", commit).await.unwrap().unwrap();
    let created = match early {
        Poll::Ready(done) => done,
        Poll::Pending => within("set", set).await,
    };
    assert!(!created.unwrap());

    assert_eq!(table.get(id).await.unwrap(), numbers.row(20).await);
    assert_eq!(numbers.posted(20).await, [id]);
    for gone in [10, 11] {
        assert!(numbers.posted(gone).await.is_empty(), "{gone}");
    }
}
