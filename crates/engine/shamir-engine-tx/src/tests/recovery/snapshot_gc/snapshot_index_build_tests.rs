use std::future::Future;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use shamir_engine_table::index2_backfill_hook::BackfillPauseHook;
use shamir_index::base_index::backfill_pause_hook::BackfillPauseHook as RebuildPauseHook;
use shamir_index::IndexState;
use shamir_storage::storage_in_memory::InMemoryRepo;
use shamir_tx::IsolationLevel;
use shamir_types::core::interner::InternerKey;
use shamir_types::core::sort_codec::encode_i64;
use shamir_types::types::common::new_map;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;

use crate::repo::{BoxRepo, RepoInstance};
use crate::table::{TableConfig, TableManager};
use crate::tx::materialize::TEST_PRE_MATERIALIZE_REPO;
use crate::tx::tests::drain::orphans::post_wal_orphan_ordering_tests::fixture;
use crate::tx::tests::recovery::snapshot_gc::snapshot_visibility_park_tests::spawn_settled_commit;

// Catches replacing the explicit allocation-high-water build pin with W:
// v11 predates Building, so no dirty-set catchup can repair an omitted row.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ready_online_index_contains_v11_while_v10_on_other_table_is_parked() {
    let (repo, hook) = fixture("snapshot_index_high_water").await;
    TEST_PRE_MATERIALIZE_REPO
        .set(repo.name().to_owned())
        .unwrap();
    let gate = repo.tx_gate().await.unwrap();
    let a = repo.get_table("a").await.unwrap();
    let b = repo.get_table("b").await.unwrap();
    a.mvcc_store_ref().unwrap().set_test_now(1_000);
    b.mvcc_store_ref().unwrap().set_test_now(1_000);
    for expected in 1..=9 {
        let unused = gate.assign_next_version_guarded();
        assert_eq!(unused.version(), expected);
        drop(unused);
    }
    let (mut lower, lower_pin) = repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();
    a.insert_tx(&InnerValue::Str("parked".into()), Some(&mut lower))
        .await
        .unwrap();
    hook.armed.store(true, Ordering::Release);
    let owned = repo.clone();
    let lower_task = tokio::spawn(async move { owned.commit_tx(lower).await });
    hook.reached.notified().await;
    assert_eq!(gate.version_allocation_high_water_mark(), 10);

    let interner = b.interner().get().await.unwrap();
    let mut row = new_map();
    row.insert(
        interner.touch_ind("name").unwrap().into_key(),
        InnerValue::Str("included".into()),
    );
    b.interner().persist().await.unwrap();
    let (mut higher, higher_pin) = repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();
    let id = b
        .insert_tx(&InnerValue::Map(row), Some(&mut higher))
        .await
        .unwrap();
    let (version, higher_task) = spawn_settled_commit(&repo, higher).await;
    assert_eq!(version, 11);
    assert_eq!(gate.visible_floor(), 9);
    assert_eq!(b.mvcc_store_ref().unwrap().version_of(id.as_bytes()), 11);

    b.create_index("by_name", &["name"]).await.unwrap();
    let index_id = interner.touch_ind("by_name").unwrap().into_key().id();
    let definition = b
        .index_manager_ref()
        .iter_indexes()
        .find(|index| index.name_interned == index_id)
        .unwrap();
    assert_eq!(definition.state, IndexState::Ready);
    let postings = b
        .index_manager_ref()
        .lookup_by_index(index_id, &[InnerValue::Str("included".into())])
        .await
        .unwrap()
        .unwrap();
    assert_eq!(postings.iter().copied().collect::<Vec<_>>(), vec![id]);
    assert_eq!(gate.visible_floor(), 9);
    assert!(!higher_task.is_finished());
    hook.resume.notify_one();
    lower_task.await.unwrap().unwrap();
    higher_task.await.unwrap().unwrap();
    drop((lower_pin, higher_pin));
}

async fn parked(what: &str, reached: impl Future<Output = ()>) {
    tokio::time::timeout(Duration::from_secs(30), reached)
        .await
        .unwrap_or_else(|_| panic!("{what} did not reach its pause"));
}

#[derive(Clone, Copy, Debug)]
enum Build {
    Regular,
    Sorted,
}

impl Build {
    async fn create(self, table: &TableManager) {
        match self {
            Self::Regular => table.create_index("by_n", &["n"]).await.unwrap(),
            Self::Sorted => table.create_sorted_index("by_n", &["n"]).await.unwrap(),
        }
    }

    /// Stop the build with the definition registered and not ready yet.
    fn pause(self, table: &TableManager, hook: Option<Arc<BackfillPauseHook>>) {
        match self {
            Self::Regular => table.set_phase_c_pause_hook(hook),
            Self::Sorted => table.set_create_sorted_index_backfill_hook(hook),
        }
    }

    async fn posted(self, table: &TableManager, index: u64, n: i64) -> Vec<RecordId> {
        match self {
            Self::Regular => table
                .index_manager_ref()
                .lookup_by_index(index, &[InnerValue::Int(n)])
                .await
                .unwrap()
                .map_or_else(Vec::new, |rows| rows.to_vec()),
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

/// A transaction stages an insert, an update and a delete while CREATE INDEX
/// runs, and commits after it.
///
/// Red for the regular index while its change to ready gave no new generation:
/// staging had only captured the rows, the build found them unchanged, and the
/// commit saw no reason to plan their entries.
#[tokio::test]
async fn rows_staged_during_a_build_and_committed_after_it_are_in_the_index() {
    for build in [Build::Regular, Build::Sorted] {
        let repo = RepoInstance::new(
            "staged_during_build".into(),
            BoxRepo::InMemory(Arc::new(InMemoryRepo::new())),
            vec![TableConfig::new("t")],
        );
        let table = repo.get_table("t").await.unwrap();
        let interner = table.interner().get().await.unwrap();
        let n: InternerKey = interner.touch_ind("n").unwrap().into_key();
        let index = interner.touch_ind("by_n").unwrap().into_key().id();
        table.interner().persist().await.unwrap();
        let row = |value: i64| {
            let mut row = new_map();
            row.insert(n.clone(), InnerValue::Int(value));
            InnerValue::Map(row)
        };
        let changed = table.insert(&row(1)).await.unwrap();
        let deleted = table.insert(&row(2)).await.unwrap();

        let hook = Arc::new(BackfillPauseHook::new());
        build.pause(&table, Some(Arc::clone(&hook)));
        let owner = table.clone();
        let create = tokio::spawn(async move { build.create(&owner).await });
        parked(&format!("{build:?}"), hook.wait_until_parked()).await;

        let (mut tx, _pin) = repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();
        let inserted = table.insert_tx(&row(3), Some(&mut tx)).await.unwrap();
        assert!(table
            .update_tx(changed, &row(4), Some(&mut tx))
            .await
            .unwrap());
        assert!(table.delete_tx(deleted, Some(&mut tx)).await.unwrap());

        build.pause(&table, None);
        hook.release();
        create.await.unwrap();
        repo.commit_tx(tx).await.unwrap();

        assert_eq!(
            build.posted(&table, index, 3).await,
            [inserted],
            "{build:?}"
        );
        assert_eq!(build.posted(&table, index, 4).await, [changed], "{build:?}");
        for gone in [1, 2] {
            assert!(
                build.posted(&table, index, gone).await.is_empty(),
                "{build:?}: {gone}"
            );
        }
    }
}

/// An online build is stopped half way and `repair()` finishes it. A
/// transaction stages a row meanwhile and commits after it.
///
/// Red while the change to ready at the end of the rebuild gave no new
/// generation: the stopped build still captures, so staging planned no entry,
/// and the commit saw no reason to.
#[tokio::test]
async fn a_row_staged_during_a_repair_and_committed_after_it_is_in_the_index() {
    let repo = RepoInstance::new(
        "staged_during_repair".into(),
        BoxRepo::InMemory(Arc::new(InMemoryRepo::new())),
        vec![TableConfig::new("t")],
    );
    let table = repo.get_table("t").await.unwrap();
    let interner = table.interner().get().await.unwrap();
    let n: InternerKey = interner.touch_ind("n").unwrap().into_key();
    let index = interner.touch_ind("by_n").unwrap().into_key().id();
    table.interner().persist().await.unwrap();
    let row = |value: i64| {
        let mut row = new_map();
        row.insert(n.clone(), InnerValue::Int(value));
        InnerValue::Map(row)
    };
    let changed = table.insert(&row(1)).await.unwrap();

    let pause = Arc::new(BackfillPauseHook::new());
    table.set_phase_c_pause_hook(Some(Arc::clone(&pause)));
    let owner = table.clone();
    let build = tokio::spawn(async move { owner.create_index("by_n", &["n"]).await });
    parked("the build", pause.wait_until_parked()).await;
    build.abort();
    assert!(build.await.unwrap_err().is_cancelled());
    table.set_phase_c_pause_hook(None);

    let manager = table.index_manager_ref();
    let pause = Arc::new(RebuildPauseHook::new());
    manager.set_create_index_backfill_hook(Some(Arc::clone(&pause)));
    let owner = table.clone();
    let repair = tokio::spawn(async move { owner.repair().await });
    parked("the repair", pause.wait_until_parked()).await;

    let (mut tx, _pin) = repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();
    let inserted = table.insert_tx(&row(3), Some(&mut tx)).await.unwrap();
    assert!(table
        .update_tx(changed, &row(4), Some(&mut tx))
        .await
        .unwrap());

    manager.set_create_index_backfill_hook(None);
    pause.release();
    repair.await.unwrap().unwrap();
    repo.commit_tx(tx).await.unwrap();

    let posted = |n| Build::Regular.posted(&table, index, n);
    assert_eq!(posted(3).await, [inserted]);
    assert_eq!(posted(4).await, [changed]);
    assert!(posted(1).await.is_empty());
}
