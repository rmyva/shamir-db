//! #2836 — an index build beside a commit that broke off after its WAL frame
//! and before its rows were applied. The drain applies them by hand here, the
//! fixture has no background pass.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use shamir_engine_table::index2_backfill_hook::BackfillPauseHook;
use shamir_storage::error::DbResult;
use shamir_tx::IsolationLevel;
use shamir_types::core::sort_codec::encode_i64;
use shamir_types::types::common::new_map;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;

use super::post_wal_orphan_ordering_tests::{fixture, panic_post_wal};
use crate::table::TableManager;
use crate::tx::materialize::TEST_PRE_MATERIALIZE_REPO;

pub(super) async fn within<T>(what: &str, work: impl Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(30), work)
        .await
        .unwrap_or_else(|_| panic!("{what}: not within 30 s"))
}

async fn id_of(table: &TableManager, name: &str) -> u64 {
    let interner = table.interner().get().await.unwrap();
    interner.touch_ind(name).unwrap().into_key().id()
}

pub(super) async fn row(table: &TableManager, n: i64) -> InnerValue {
    let interner = table.interner().get().await.unwrap();
    let mut row = new_map();
    row.insert(
        interner.touch_ind("n").unwrap().into_key(),
        InnerValue::Int(n),
    );
    InnerValue::Map(row)
}

#[derive(Clone, Copy, Debug)]
pub(super) enum Build {
    Regular,
    Unique,
    Sorted,
}

impl Build {
    fn name(self) -> &'static str {
        match self {
            Self::Regular => "regular",
            Self::Unique => "unique",
            Self::Sorted => "sorted",
        }
    }

    pub(super) async fn create(self, table: &TableManager) -> DbResult<()> {
        match self {
            Self::Regular => table.create_index(self.name(), &["n"]).await,
            Self::Unique => table.create_unique_index(self.name(), &["n"]).await,
            Self::Sorted => table.create_sorted_index(self.name(), &["n"]).await,
        }
    }

    pub(super) async fn posted(self, table: &TableManager, n: i64) -> Vec<RecordId> {
        let index = id_of(table, self.name()).await;
        let value = [InnerValue::Int(n)];
        match self {
            Self::Regular => table
                .index_manager_ref()
                .lookup_by_index(index, &value)
                .await
                .unwrap()
                .map_or_else(Vec::new, |rows| rows.to_vec()),
            Self::Unique => table
                .index_manager_ref()
                .lookup_by_unique_index(index, &value)
                .await
                .unwrap()
                .into_iter()
                .collect(),
            Self::Sorted => {
                let mut value = Vec::new();
                encode_i64(&mut value, n);
                table
                    .sorted_indexes()
                    .lookup_range(index, Some(&value), Some(&value))
                    .await
                    .unwrap()
            }
        }
    }
}

/// The commit broke off before the build began. The build waits until the drain
/// has applied it, without what the drain needs: from the second round on the
/// commit has entries for the index before, which are written under the
/// admission of the repository and the write barrier.
///
/// Red while the build looked for no such commit: the scan did not find the
/// row, nothing captured it, and the ready index never had it.
#[tokio::test]
async fn a_build_waits_for_a_commit_that_broke_off() {
    let (repo, hook) = fixture("build_waits_for_orphan").await;
    TEST_PRE_MATERIALIZE_REPO
        .set(repo.name().to_owned())
        .unwrap();
    let table = repo.get_table("a").await.unwrap();
    let gate = repo.tx_gate().await.unwrap();
    for (n, build) in (1..).zip([Build::Regular, Build::Sorted, Build::Unique]) {
        let (mut tx, pin) = repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();
        let value = row(&table, n).await;
        let id = table.insert_tx(&value, Some(&mut tx)).await.unwrap();
        table.interner().persist().await.unwrap();
        let version = within("orphan", panic_post_wal(&repo, &hook, tx)).await;
        drop(pin);
        assert_eq!(gate.unreplayed_commit(), Some(version));
        assert!(table.get(id).await.is_err(), "{build:?}: applied too early");

        let owner = table.clone();
        let create = tokio::spawn(async move { build.create(&owner).await });
        within("the build neither waited nor ended", async {
            // Red: it ends.
            while !create.is_finished() && gate.completion().waiter_count() == 0 {
                tokio::task::yield_now().await;
            }
        })
        .await;
        within("drain", repo.drainer().drain_all(&repo.core))
            .await
            .unwrap();
        within("build", create).await.unwrap().unwrap();

        assert_eq!(gate.unreplayed_commit(), None);
        assert_eq!(table.get(id).await.unwrap(), value, "{build:?}");
        assert_eq!(build.posted(&table, n).await, [id], "{build:?}");
    }
    let report = table.verify().await.unwrap();
    assert!(report.is_healthy(), "{report:?}");
}

/// The commit is staged after the index is registered, so its rows are only
/// captured, and it breaks off while the build runs. The build cannot wait: the
/// drain needs the admission the build holds, because of the older index.
///
/// Red while the last round took the applied values only: the index became
/// ready with 1 and 2 in it and without 3 and 4.
#[tokio::test]
async fn a_commit_that_breaks_off_during_a_build_is_in_the_index() {
    let (repo, hook) = fixture("orphan_during_build").await;
    TEST_PRE_MATERIALIZE_REPO
        .set(repo.name().to_owned())
        .unwrap();
    let table = repo.get_table("a").await.unwrap();
    let gate = repo.tx_gate().await.unwrap();
    let changed = table.insert(&row(&table, 1).await).await.unwrap();
    let deleted = table.insert(&row(&table, 2).await).await.unwrap();
    table.interner().persist().await.unwrap();
    Build::Sorted.create(&table).await.unwrap();

    let pause = Arc::new(BackfillPauseHook::new());
    table.set_phase_c_pause_hook(Some(Arc::clone(&pause)));
    let owner = table.clone();
    let create = tokio::spawn(async move { Build::Regular.create(&owner).await });
    within("the pause of the build", pause.wait_until_parked()).await;
    table.set_phase_c_pause_hook(None);

    let (mut tx, pin) = repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();
    let inserted = table
        .insert_tx(&row(&table, 3).await, Some(&mut tx))
        .await
        .unwrap();
    let four = row(&table, 4).await;
    assert!(table
        .update_tx(changed, &four, Some(&mut tx))
        .await
        .unwrap());
    assert!(table.delete_tx(deleted, Some(&mut tx)).await.unwrap());
    within("orphan", panic_post_wal(&repo, &hook, tx)).await;
    drop(pin);
    assert!(table.get(inserted).await.is_err(), "applied too early");

    pause.release();
    within("build", create).await.unwrap().unwrap();
    assert!(gate.unreplayed_commit().is_some(), "nobody has drained");
    within("drain", repo.drainer().drain_all(&repo.core))
        .await
        .unwrap();

    assert_eq!(table.get(changed).await.unwrap(), four);
    assert!(table.get(deleted).await.is_err());
    for build in [Build::Regular, Build::Sorted] {
        assert_eq!(build.posted(&table, 3).await, [inserted], "{build:?}");
        assert_eq!(build.posted(&table, 4).await, [changed], "{build:?}");
        for gone in [1, 2] {
            assert!(
                build.posted(&table, gone).await.is_empty(),
                "{build:?}: {gone}"
            );
        }
    }
    let report = table.verify().await.unwrap();
    assert!(report.is_healthy(), "{report:?}");
}
