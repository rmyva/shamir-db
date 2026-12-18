//! #534 — index2 CREATE INDEX correctness: lost-write race (finding 1) +
//! crash-orphan-id-reuse window (finding 2).
//!
//! Finding 1 (lost-write race): `create_index_v2` backfills a new index2
//! backend from a snapshot of existing rows, THEN registers it. Without a
//! write-barrier, a row written by a concurrent writer AFTER the backfill's
//! stream cursor has passed its key position but BEFORE the backend is
//! registered is seen by NEITHER the backfill (already past it) NOR the live
//! `index2_on_insert` hook (backend not yet routable) — permanently missing
//! from the new index. The fix holds `unique_write_lock` across
//! backfill→register AND flips `index2_create_barrier` so EVERY writer path
//! (even on an index2-only table with no base_index unique index) serializes
//! against the create for its duration.
//!
//! The regression test drives a concurrent writer INTO that exact window via
//! the test-only `create_index2_backfill_hook`, which parks the create between
//! backfill and register. WITHOUT the fix the concurrent insert slips through
//! and the row is lost; WITH the fix the insert blocks on the barrier until the
//! create finishes, then lands in the new index.
//!
//! Finding 2 (crash-orphan-id-reuse): `allocate_id()` is a non-durable
//! `AtomicU32::fetch_add`; the id only becomes durable at the FINAL
//! `save_index2_metadata`. A crash mid-create leaves postings under an id that
//! was never persisted, and on restart `next_id` resets to the last persisted
//! watermark — so the SAME id could be reallocated to a DIFFERENT index. The
//! fix persists the reserved `next_id` immediately after `allocate_id()`,
//! before backfill. The regression test simulates crash-then-restart and
//! asserts the interrupted id is never reallocated.

use crate::table::{PostBarrierPreWriteHook, TEST_POST_BARRIER_PRE_WRITE_HOOK};
use shamir_storage::storage_in_memory::InMemoryStore;
#[cfg(feature = "fjall")]
use shamir_storage::types::Repo;
use shamir_storage::types::Store;
use tokio::sync::Notify;

use std::sync::Arc;
use std::time::Duration;
#[cfg(feature = "fjall")]
use tempfile::TempDir;

use shamir_query_builder::write;
use shamir_query_builder::write::doc;
use shamir_query_builder::write::field_dictionary::{FieldResolver, LocalFieldDictionary};
use shamir_query_types::admin::types::CreateIndexOp;
use shamir_query_types::read::{FieldId, IdPath};
use shamir_tx::IsolationLevel;
use shamir_types::core::interner::{InternerKey, TouchInd};
use shamir_types::types::common::new_map_wc;
use shamir_types::types::value::InnerValue;

use crate::repo::RepoInstance;
use crate::table::index2_backfill_hook::BackfillPauseHook;
use crate::table::TableConfig;
use crate::table::TableManager;
use shamir_engine_repo::repo_types::BoxRepo;
use shamir_index::backend::{IndexQuery, IndexResult};
use shamir_index::functional_backend::FunctionalBackend;
use shamir_storage::storage_in_memory::InMemoryRepo;

fn make_repo() -> RepoInstance {
    let repo = Arc::new(InMemoryRepo::new());
    RepoInstance::new("test".into(), BoxRepo::InMemory(repo), Vec::new())
}

async fn key_id(tbl: &TableManager, name: &str) -> u64 {
    let interner = tbl.interner().get().await.unwrap();
    match interner.touch_ind(name).unwrap() {
        TouchInd::Exists(k) | TouchInd::New(k) => k.id(),
    }
}
/// One-segment `IdPath` over an interned field id (FK1).
fn single_path(id: u64) -> IdPath {
    IdPath::new(vec![FieldId::new(id).expect("nonzero id")]).expect("nonempty path")
}

/// Builder scope over the fixture dictionary (`name`), resolved from the
/// table's actual interner ids (FK1).
async fn scope(tbl: &TableManager) -> std::rc::Rc<dyn FieldResolver> {
    let id = key_id(tbl, "name").await;
    let dict = LocalFieldDictionary::from_pairs([(
        "name",
        FieldId::new(id).expect("nonzero fixture field id"),
    )])
    .unwrap();
    std::rc::Rc::new(dict)
}

fn record_with_str(key: u64, val: &str) -> InnerValue {
    let mut m = new_map_wc(1);
    m.insert(InternerKey::new(key), InnerValue::Str(val.into()));
    InnerValue::Map(m)
}

/// A functional `lower(<field>)` index create op.
fn functional_lower_op(name: &str, table: &str, field: u64) -> CreateIndexOp {
    CreateIndexOp {
        create_index: name.into(),
        table: table.into(),
        fields: vec![single_path(field)],
        unique: false,
        sorted: false,
        repo: "main".into(),
        index_type: Some("functional".into()),
        fts_tokenizer: None,
        fts_language: None,
        functional_op: Some("lower".into()),
        functional_args: None,
        vector_dim: None,
        vector_metric: None,
        vector_quantization: None,
        include: Vec::new(),
        if_not_exists: false,
    }
}

/// Resolve the set of record ids the functional `lower` index holds for a given
/// (already-lowercased) string value, by querying the backend directly.
async fn functional_lookup(tbl: &TableManager, index_name_id: u64, lowered: &str) -> Vec<[u8; 16]> {
    let backend = tbl
        .index2_registry()
        .get_by_name(index_name_id)
        .await
        .expect("functional backend must be registered");
    let key = FunctionalBackend::hash_value(&InnerValue::Str(lowered.into()));
    let mut keys: smallvec::SmallVec<[Vec<u8>; 4]> = smallvec::SmallVec::new();
    keys.push(key.to_vec());
    match backend.lookup(IndexQuery::Point { keys }).await.unwrap() {
        IndexResult::Set(s) => s.iter().map(|rid| *rid.as_bytes()).collect(),
        IndexResult::Ranked(v) => v.iter().map(|(rid, _)| *rid.as_bytes()).collect(),
    }
}

// ============================================================================
// Finding 1 — lost-write race
// ============================================================================

/// THE #534-finding-1 proof. A row inserted DURING `create_index_v2` (inside
/// the backfill→register window) must NOT be lost — it must be queryable via
/// the new functional index afterward.
///
/// Determinism: the test-only `create_index2_backfill_hook` parks the create
/// exactly at the window (backfill done, backend not yet registered). The
/// concurrent insert is then driven while the create is parked.
///
/// Pre-fix (no barrier): the create does NOT hold `unique_write_lock`, and an
/// insert on a functional-only table takes no lock either, so the insert
/// completes while the create is parked — but the backfill already ran (missed
/// the new row) and the backend isn't registered yet (live hook can't route
/// it), so the row is LOST → the final assertion fails.
///
/// Post-fix: the parked create still holds `unique_write_lock` and has set
/// `index2_create_barrier`, so the concurrent insert BLOCKS until the create
/// registers the backend and releases the lock; the insert's live
/// `index2_on_insert` hook then routes the row into the new index → found.
#[tokio::test]
async fn insert_during_index2_create_is_not_lost() {
    let repo = make_repo();
    repo.add_table_for_test(TableConfig::new("people"));
    let tbl = repo.get_table("people").await.unwrap();

    let name_field = key_id(&tbl, "name").await;

    // One pre-existing row so the backfill has something to stream.
    let _pre = tbl
        .insert(&record_with_str(name_field, "Alice"))
        .await
        .unwrap();

    // Install the deterministic pause hook.
    let hook = Arc::new(BackfillPauseHook::new());
    tbl.set_create_index2_backfill_hook(Some(Arc::clone(&hook)));

    // Spawn the create; it will park at the backfill→register window.
    let tbl_create = tbl.clone();
    let create_name_id = key_id(&tbl, "name").await;
    let create = tokio::spawn(async move {
        tbl_create
            .create_index_v2(&functional_lower_op("lower_name", "people", create_name_id))
            .await
    });

    // Wait until the create is parked in the window (backfill complete, backend
    // not yet registered). No timing guesswork — this is a rendezvous.
    hook.wait_until_parked().await;

    // Now insert a NEW row while the create is parked in the exact lost-write
    // window. WITH the fix this blocks on the barrier the parked create holds.
    let tbl_insert = tbl.clone();
    let insert =
        tokio::spawn(async move { tbl_insert.insert(&record_with_str(name_field, "Bob")).await });

    // Give the insert task time to reach — and (post-fix) block on — the
    // barrier. Post-fix it must still be running; pre-fix it would already have
    // completed (no lock), demonstrating the window is open.
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert!(
        !insert.is_finished(),
        "post-fix: the concurrent insert must BLOCK on the write-barrier held \
         by the parked create_index_v2 (pre-fix it completes here, proving the \
         lost-write window was open)"
    );

    // Release the create — it registers the backend and drops the barrier+lock.
    hook.release();
    create.await.unwrap().expect("create_index_v2 must succeed");
    // The insert can now proceed and be routed to the (now registered) index.
    let bob = insert.await.unwrap().expect("insert must succeed");

    // The concurrently-inserted "Bob" row must be present in the new index.
    let owners = functional_lookup(&tbl, key_id(&tbl, "lower_name").await, "bob").await;
    assert!(
        owners.contains(bob.as_bytes()),
        "the row inserted during create_index_v2 must be indexed (not lost)"
    );

    // And the pre-existing "Alice" row must be present too (backfill correctness).
    let alice_owners = functional_lookup(&tbl, key_id(&tbl, "lower_name").await, "alice").await;
    assert_eq!(
        alice_owners.len(),
        1,
        "pre-existing row must be backfilled into the new index"
    );
}

/// Simpler companion proof: with no hook installed, a real `create_index_v2`
/// acquires `unique_write_lock`. Hold it externally and confirm the create
/// blocks until released — the barrier is genuinely taken (pre-fix the create
/// took no lock and this would NOT block).
#[tokio::test]
async fn create_index_v2_acquires_write_barrier() {
    let repo = make_repo();
    repo.add_table_for_test(TableConfig::new("people"));
    let tbl = repo.get_table("people").await.unwrap();
    let name_field = key_id(&tbl, "name").await;
    let _pre = tbl
        .insert(&record_with_str(name_field, "Alice"))
        .await
        .unwrap();

    // Hold the barrier the create must acquire.
    let guard = tbl.unique_write_lock().lock_owned().await;

    let tbl_create = tbl.clone();
    let create_name_id = key_id(&tbl, "name").await;
    let create = tokio::spawn(async move {
        tbl_create
            .create_index_v2(&functional_lower_op("lower_name", "people", create_name_id))
            .await
    });

    tokio::time::sleep(Duration::from_millis(80)).await;
    assert!(
        !create.is_finished(),
        "create_index_v2 must block on the unique_write_lock held here (pre-fix \
         it did not acquire the lock and would finish)"
    );

    drop(guard);
    create
        .await
        .unwrap()
        .expect("create must complete once lock released");
    // Sanity: backend registered.
    assert!(
        tbl.index2_registry()
            .get_by_name(key_id(&tbl, "lower_name").await)
            .await
            .is_some(),
        "backend must be registered after create completes"
    );
}

// ============================================================================
// Finding 1 — backfill regression for fts / functional / vector
// ============================================================================

/// Common-case (non-racing) backfill: a functional index created on a
/// non-empty table indexes the pre-existing rows. Regression guard that the
/// added locking + reserve-id persist did not break the backfill itself.
#[tokio::test]
async fn functional_backfill_indexes_preexisting_rows() {
    let repo = make_repo();
    repo.add_table_for_test(TableConfig::new("people"));
    let tbl = repo.get_table("people").await.unwrap();
    let name_field = key_id(&tbl, "name").await;

    let a = tbl
        .insert(&record_with_str(name_field, "Carol"))
        .await
        .unwrap();
    let b = tbl
        .insert(&record_with_str(name_field, "carol"))
        .await
        .unwrap();

    tbl.create_index_v2(&functional_lower_op(
        "lower_name",
        "people",
        key_id(&tbl, "name").await,
    ))
    .await
    .unwrap();

    // Both rows lower() to "carol" → both must be indexed under that key.
    let owners = functional_lookup(&tbl, key_id(&tbl, "lower_name").await, "carol").await;
    assert!(owners.contains(a.as_bytes()) && owners.contains(b.as_bytes()));
    assert_eq!(owners.len(), 2);
}

// ============================================================================
// Finding 2 — crash-orphan-id-reuse
// ============================================================================

/// Disk-backed fjall fixture: a real `RepoInstance` over a tempdir with
/// `BoxRepoFactory::fjall_raw` (bit-for-bit on-disk semantics, no MemBuffer
/// buffering window). Built on the UNRECOVERED test-only constructor so the
/// reopen below is a genuine restart over the persisted image, not a
/// recovery-flushed one. The `TempDir` is declared before the repo handle,
/// so it is dropped LAST and the on-disk image outlives every handle.
#[cfg(feature = "fjall")]
async fn disk_people_repo(backing: &std::path::Path) -> RepoInstance {
    RepoInstance::from_factory_for_recovery_test(
        "default".into(),
        shamir_engine_repo::repo_types::BoxRepoFactory::fjall_raw(backing.to_path_buf()),
        vec![TableConfig::new("people")],
    )
    .await
    .unwrap()
}

/// Bounded-retry unrecovered reopen over the SAME backing directory: the
/// fjall file lock releases lazily after the previous handles drop.
#[cfg(feature = "fjall")]
async fn reopen_disk_people_repo_unrecovered(backing: &std::path::Path) -> RepoInstance {
    let mut repo = None;
    for _attempt in 0..50 {
        match RepoInstance::from_factory_for_recovery_test(
            "default".into(),
            shamir_engine_repo::repo_types::BoxRepoFactory::fjall_raw(backing.to_path_buf()),
            vec![TableConfig::new("people")],
        )
        .await
        {
            Ok(opened) => {
                repo = Some(opened);
                break;
            }
            Err(_) => tokio::time::sleep(Duration::from_millis(100)).await,
        }
    }
    repo.expect("unrecovered reopen must succeed within the retry bound")
}

/// Simulate a crash mid-CREATE (real `create_index_v2`, deterministically
/// interrupted at the backfill→register window) followed by a restart, and
/// assert the reserved id is NOT handed out again and the `Building`
/// descriptor is still on disk.
///
/// Production ordering (see `write_domain_index_admitted`): the FIRST
/// `save_index2_metadata_with_pending` — which both advances the durable
/// `next_id` watermark past the reserved id (#534 finding 2) and persists
/// the in-flight `Building` descriptor as the crash-restart marker (F-50
/// Step 3b) — runs BEFORE the backfill and the `create_index2_backfill_hook`
/// park point. Aborting the parked create therefore leaves exactly the
/// interrupted-CREATE disk state: reservation + `Building` descriptor
/// persisted, final `Ready` persist never run.
///
/// The store is a REAL disk-backed fjall repo over a tempdir: every handle
/// is dropped to simulate the interrupted process (no flush, no shutdown
/// path), and the "restart" is a genuine unrecovered reopen of the same
/// directory. The persisted metadata is read back through
/// `seed_backing_repo()`'s raw backing repo (`__info__people` store), not
/// through any surviving in-memory state.
#[cfg(feature = "fjall")]
#[tokio::test]
async fn crashed_index2_id_is_not_reallocated_after_restart() {
    let dir = TempDir::new().unwrap();
    let backing = dir.path().join("repo");
    std::fs::create_dir_all(&backing).unwrap();

    // --- "process 1": run a REAL create_index_v2 and interrupt it. ---
    let repo = disk_people_repo(&backing).await;
    let tbl = repo.get_table("people").await.unwrap();
    let name_field = key_id(&tbl, "name").await;
    let _pre = tbl
        .insert(&record_with_str(name_field, "Alice"))
        .await
        .unwrap();

    // Install the deterministic pause hook: the create parks after the
    // reservation/Building persist AND the backfill, BEFORE registry
    // registration and the final Ready persist.
    let hook = Arc::new(BackfillPauseHook::new());
    tbl.set_create_index2_backfill_hook(Some(Arc::clone(&hook)));

    let tbl_create = tbl.clone();
    let create_name_id = key_id(&tbl, "name").await;
    let create = tokio::spawn(async move {
        tbl_create
            .create_index_v2(&functional_lower_op("lower_name", "people", create_name_id))
            .await
    });
    // Rendezvous with the parked create WITHOUT assuming it parks: poll the
    // hook AND the JoinHandle together, so an early-exiting create (e.g. an
    // admission/validation error) is detected instead of hanging forever on
    // a `reached` notification that will never fire.
    let mut parked = false;
    for _ in 0..400 {
        tokio::select! {
            _ = hook.wait_until_parked() => {
                parked = true;
                break;
            }
            _ = tokio::time::sleep(Duration::from_millis(25)) => {
                if create.is_finished() {
                    break;
                }
            }
        }
    }
    if !parked {
        // The create exited without reaching the window (early error or
        // panic). Release the hook FIRST — if the task is genuinely dead no
        // waiter is parked on `resume`, but a racing park must never be left
        // hanging — then fail with the task's ACTUAL outcome instead of the
        // cancelled-join `Err(IsCancelled)` we would otherwise see below.
        hook.release();
        let outcome = create
            .await
            .expect("create_index_v2 task must not panic before parking");
        panic!("create_index_v2 exited before reaching the backfill window: {outcome:?}");
    }

    // Interrupt: abort the parked create — the final `Ready` persist and the
    // registry insert never run. The task was verifiably alive-and-parked
    // above (checked BEFORE cancellation), so the join below can only yield
    // a cancellation; awaiting it guarantees the task's guards
    // (unique_write_lock, domain permit) are fully dropped before we
    // simulate the crash.
    create.abort();
    let _ = create.await;

    // Crash: drop every handle WITHOUT any flush or shutdown path.
    drop(tbl);
    drop(repo);

    // --- "process 2": genuine unrecovered reopen over the same image. ---
    let repo2 = reopen_disk_people_repo_unrecovered(&backing).await;
    let info_store = repo2
        .seed_backing_repo()
        .store_get("__info__people")
        .await
        .unwrap();
    let (_envelope_version, persisted) =
        shamir_index::persistence::load_index2_metadata(&info_store)
            .await
            .unwrap()
            .expect("the interrupted create's reservation must be on disk");

    // The Building descriptor survived: reserved id, name, and the
    // crash-restart marker state that a later open uses to self-heal.
    assert_eq!(
        persisted.descriptors.len(),
        1,
        "exactly the interrupted index's descriptor must be persisted"
    );
    let descriptor = &persisted.descriptors[0];
    assert_eq!(descriptor.name, "lower_name");
    let reserved_id = descriptor.id;
    assert_eq!(
        descriptor.state,
        shamir_index::state::IndexState::Building,
        "the interrupted create's descriptor must still be Building on disk"
    );
    // The durable watermark advanced PAST the reserved id.
    assert!(
        persisted.next_id > reserved_id,
        "next_id watermark must have advanced past the reserved id"
    );

    // Raw-marker inspection is complete; `repo2` has NOT had `get_table`
    // called yet, so the on-disk `Building` marker has not triggered the
    // open-path self-heal. Now open the REAL table manager on the same
    // repository — its open path self-heals (rebuilds or removes) the
    // persisted `Building` marker — and prove the id watermark survived the
    // restart through the production create path, NOT a manually seeded
    // registry: a genuine `create_index_v2` on the reopened manager must
    // allocate an id strictly greater than the interrupted one.
    let tbl2 = repo2.get_table("people").await.unwrap();
    let create2_name_id = key_id(&tbl2, "name").await;
    tbl2.create_index_v2(&functional_lower_op(
        "lower_name_after_restart",
        "people",
        create2_name_id,
    ))
    .await
    .expect("post-restart create_index_v2 must succeed on the reopened table");

    let descriptors = tbl2.index2_registry().all_descriptors().await;
    let created = descriptors
        .iter()
        .find(|d| d.name == "lower_name_after_restart")
        .expect("the post-restart create must register its descriptor");
    assert_ne!(
        created.id, reserved_id,
        "an interrupted-create index2 id must not be reallocated after restart"
    );
    assert!(
        created.id > reserved_id,
        "the reopened table's next index id must be past the interrupted \
         reservation (reserved {reserved_id}, allocated {}) — proves the \
         persisted watermark was restored by the real open path",
        created.id
    );
}

/// Negative control for finding 2: WITHOUT the reserve-persist (the pre-fix
/// behaviour), a crash-then-restart WOULD reallocate the same id. This test
/// documents the hazard the fix closes by reproducing the pre-fix sequence
/// (allocate, but do NOT persist before the crash) and showing the id repeats.
#[tokio::test]
async fn without_reserve_persist_crashed_id_would_be_reused() {
    let info_store: Arc<dyn Store> = Arc::new(InMemoryStore::new());

    // Pre-fix sequence: allocate, then crash BEFORE persisting anything.
    let reg1 = shamir_index::IndexRegistry::new();
    let crashed_id = reg1.allocate_id();
    // (no save_index2_metadata here — this is the pre-fix window)

    // Restart: nothing persisted → next_id stays at its fresh default.
    let reg2 = shamir_index::IndexRegistry::new();
    let loaded = shamir_index::persistence::load_index2_metadata(&info_store)
        .await
        .unwrap();
    assert!(loaded.is_none(), "nothing was persisted pre-fix");
    // next_id was never advanced → the same id is handed out again.
    let reused = reg2.allocate_id();
    assert_eq!(
        reused, crashed_id,
        "documents the pre-fix hazard: without the reserve-persist the crashed \
         id is reallocated to a different index definition"
    );
}

// ============================================================================
// #538 — tx-commit-path sibling of #534's lost-write race test
// ============================================================================
//
// #534's fix (`index2_create_barrier` + `needs_write_barrier()`) only reaches
// the non-tx writer methods in `table_manager_crud.rs`. Every REAL client DML
// statement instead runs through the tx-commit pipeline (`execute_insert_tx`
// et al. in `write_exec.rs` → `insert_tx_many_bytes` et al. in
// `table_manager_tx_ops.rs` for STAGING → `repo.commit_tx` for the Phase
// 2.5-5c commit pipeline). #538 closes part of that gap:
//
// Part A (closed here): `pre_commit.rs`'s Phase 2.5 prelock now acquires
// `unique_write_lock` for every table this tx wrote to that has
// `needs_write_barrier() == true` (not just tables with a base_index unique
// index) — so a tx's COMMIT now serializes against an in-flight
// `create_index_v2` on an index2-only table, mirroring the non-tx fix.
//
// Part B (CLOSED for the functional-insert case by F-50 #869 spike — see
// `f50_index_lifecycle_spike_tests.rs` and the decision memo at
// `docs/dev-artifacts/research/f50-index-lifecycle-spike.md`): the index2
// ops-PLAN (`tx.index_write_set`) is captured at STAGE time against an
// `all_backends()` snapshot, which can be taken before the barrier ever goes
// up. If staging completes before the new backend is registered, the plan
// simply has no ops for it — Part A's commit-time serialization cannot
// retroactively add ops to an already-built plan. So a tx that stages AND
// commits entirely inside the backfill→register window previously lost the
// row from the NEW index: Phase 5a wrote the row's data as usual (that part
// was never at risk), but Phase 5c had nothing to apply for the new backend.
//
// F-50 closes this for the prototyped case (functional index, single-row
// insert) via `pre_commit_prelock` Phase 2.7: re-derive index2 ops against
// the LIVE backend registry (gated by `IndexRegistry`'s generation counter,
// captured at stage time) and append them to `tx.index_write_set` BEFORE the
// WAL entry is built. The test below now asserts the CLOSED behavior.

/// tx-path sibling of #534's `insert_during_index2_create_is_not_lost`,
/// scoped to prove Part A alone: a tx that STAGES before the barrier goes up
/// (so its stage-time `all_backends()` snapshot cannot possibly be missing
/// anything relevant to ITS OWN write — there is no index2 backend at all
/// yet at stage time) but whose COMMIT lands inside the parked
/// backfill→register window must have its commit BLOCK on the barrier
/// (Part A), and — because staging happened before any index existed and
/// therefore staged zero index2 ops for a still-nonexistent backend — this
/// case does not depend on Part B at all: there is nothing for the new index
/// to miss, since this tx's row was never written to a table with a
/// same-type index2 backend at stage time. The point of this test is
/// narrower and more mechanical than the ops-plan question: it proves the
/// commit-time serialization itself (Part A) is real — pre-fix the commit
/// races the parked create and finishes immediately; post-fix it blocks
/// until the create releases the barrier.
#[tokio::test]
async fn tx_commit_blocks_on_index2_create_barrier_part_a() {
    let repo = make_repo();
    repo.add_table_for_test(TableConfig::new("people"));
    let tbl = repo.get_table("people").await.unwrap();

    let name_field = key_id(&tbl, "name").await;

    // One pre-existing row so the backfill has something to stream.
    let _pre = tbl
        .insert(&record_with_str(name_field, "Alice"))
        .await
        .unwrap();

    // Install the deterministic pause hook and spawn the create — it parks
    // at the backfill→register window (backfill done, backend NOT yet
    // registered, `unique_write_lock` + `index2_create_barrier` both up).
    let hook = Arc::new(BackfillPauseHook::new());
    tbl.set_create_index2_backfill_hook(Some(Arc::clone(&hook)));
    let tbl_create = tbl.clone();
    let create_name_id = key_id(&tbl, "name").await;
    let create = tokio::spawn(async move {
        tbl_create
            .create_index_v2(&functional_lower_op("lower_name", "people", create_name_id))
            .await
    });
    hook.wait_until_parked().await;

    // Stage a tx-path insert of a NEW row via the real client DML entry
    // point (`execute_insert_tx`), then spawn ITS COMMIT while the create is
    // still parked. Staging happens here, BEFORE the spawned commit runs —
    // at this instant the new functional backend does not exist yet in
    // ANY form (not even mid-backfill), so `insert_tx_many_bytes`'s
    // `all_backends()` snapshot is trivially complete for this tx (it simply
    // has no functional backend to plan ops against). This isolates Part A's
    // effect (commit-time serialization) from Part B's ops-plan-staleness
    // question, which `stage_and_commit_inside_window_still_misses_new_index_part_b_open`
    // exercises separately.
    let (mut tx, _guard) = repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();
    let op = write::insert("people")
        .rows([doc().set("name", "Bob").unwrap()])
        .build(scope(&tbl).await.as_ref())
        .expect("insert lowers through scope");
    let result = tbl
        .execute_insert_tx(
            &op,
            &mut tx,
            true,
            None,
            &shamir_types::access::Actor::System,
            0,
        )
        .await
        .unwrap();
    assert_eq!(result.affected, 1);
    let bob = result.records[0].id.expect("insert must assign an id");

    let repo_commit = repo.clone();
    let commit = tokio::spawn(async move { repo_commit.commit_tx(tx).await });

    // Give the commit task time to reach — and (post-fix) block on — the
    // barrier. Post-fix (Part A applied) it must still be running; pre-fix
    // it would already have completed (Phase 2.5 never even looks at this
    // index2-only table's barrier), demonstrating the commit-time gap #538
    // exists to close.
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert!(
        !commit.is_finished(),
        "post-fix (#538 Part A): the tx commit must BLOCK on the write-barrier \
         held by the parked create_index_v2 (pre-fix it completes here, proving \
         the tx-commit-path gap #534 left open was real)"
    );

    // Release the create — it registers the backend and drops the barrier.
    hook.release();
    create.await.unwrap().expect("create_index_v2 must succeed");
    commit
        .await
        .unwrap()
        .expect("tx commit must succeed once the barrier is released");

    // Sanity: the row physically exists (Phase 5a always applies regardless
    // of Part A/B — this was never the at-risk part).
    let _ = tbl.get(bob).await.expect("row must be physically present");
}

/// F-50 (#869 spike) — Part-B residual CLOSED for the functional-insert case.
///
/// Previously (pre-F-50) this test honestly reproduced the open residual: a
/// tx whose STAGE **and** COMMIT both land inside the backfill→register
/// window lost the row from the newly-created index, because Part A only
/// serializes the commit's TIMING against the barrier — it cannot
/// retroactively add ops to `tx.index_write_set`, which was built (empty for
/// the new backend) at stage time. That test asserted the MISS and passed,
/// documenting the gap.
///
/// F-50 closes it: `pre_commit_prelock` Phase 2.7 re-derives index2 ops for
/// backends registered after this tx's stage-time generation (captured via
/// `note_index2_stage_gen`) and appends them to `tx.index_write_set` BEFORE
/// the WAL entry is serialized. The re-derivation runs AFTER Phase 2.5's
/// barrier lock is acquired (so the parked create has finished registering by
/// then), so the live `backends_newer_than(stage_gen)` snapshot it takes
/// includes the new functional backend → Carol's posting is planned and
/// written at Phase 5c → the row IS now queryable via the new index.
///
/// Scope: this closes the functional/INSERT case. Vector (HNSW via
/// `tx.staged_vectors`), fts, and the sorted-index residual are Step 2 — see
/// the F-50 memo's implementation plan.
#[tokio::test]
async fn stage_and_commit_inside_window_now_indexes_new_index_part_b_closed() {
    let repo = make_repo();
    repo.add_table_for_test(TableConfig::new("people"));
    let tbl = repo.get_table("people").await.unwrap();

    let name_field = key_id(&tbl, "name").await;

    let _pre = tbl
        .insert(&record_with_str(name_field, "Alice"))
        .await
        .unwrap();

    let hook = Arc::new(BackfillPauseHook::new());
    tbl.set_create_index2_backfill_hook(Some(Arc::clone(&hook)));
    let tbl_create = tbl.clone();
    let create_name_id = key_id(&tbl, "name").await;
    let create = tokio::spawn(async move {
        tbl_create
            .create_index_v2(&functional_lower_op("lower_name", "people", create_name_id))
            .await
    });
    hook.wait_until_parked().await;

    // Both STAGE and (spawned) COMMIT happen here, entirely inside the
    // parked window — mirrors #534's non-tx test shape exactly, but via the
    // tx-path entry point.
    let (mut tx, _guard) = repo.begin_tx(IsolationLevel::Snapshot).await.unwrap();
    let op = write::insert("people")
        .rows([doc().set("name", "Carol").unwrap()])
        .build(scope(&tbl).await.as_ref())
        .expect("insert lowers through scope");
    let result = tbl
        .execute_insert_tx(
            &op,
            &mut tx,
            true,
            None,
            &shamir_types::access::Actor::System,
            0,
        )
        .await
        .unwrap();
    let carol = result.records[0].id.expect("insert must assign an id");

    let repo_commit = repo.clone();
    let commit = tokio::spawn(async move { repo_commit.commit_tx(tx).await });

    // Let the commit block on the Part-A barrier, then release the create.
    tokio::time::sleep(Duration::from_millis(80)).await;
    hook.release();
    create.await.unwrap().expect("create_index_v2 must succeed");
    commit
        .await
        .unwrap()
        .expect("tx commit must succeed (data write is never at risk)");

    // The row IS physically present (Phase 5a is unconditional).
    let _ = tbl
        .get(carol)
        .await
        .expect("row must be physically present");

    // F-50: the row IS now queryable via the new functional index — Part B's
    // guaranteed-miss residual is CLOSED for this case. The commit's Phase 2.7
    // re-derived Carol's posting against the live backend (registered after
    // this tx's stage-time generation) and appended it before WAL
    // serialization, so Phase 5c wrote it.
    let owners = functional_lookup(&tbl, key_id(&tbl, "lower_name").await, "carol").await;
    assert!(
        owners.contains(carol.as_bytes()),
        "F-50: the row staged+committed inside the backfill→register window \
         MUST now be indexed — Part B is closed for the functional-insert case \
         (if this fails, the Phase 2.7 re-derivation regressed)"
    );
}

// ============================================================================
// F-56 (#882, P0) — `create_index_v2` DRAIN proof.
//
// The `index2_create_barrier` + `unique_write_lock` (above) close the lost-write
// race for a writer that observes the barrier ALREADY up. But they leave open a
// check-then-act gap: a fast-path writer that read `needs_write_barrier() ==
// false` a moment BEFORE `create_index_v2` raised the barrier is in its drain
// set and still mid-flight (its data-store write has NOT landed) when the create
// raises the barrier. The flag + lock alone never wait for such a writer — it
// proceeds lock-free through its whole validate→write→index sequence with no
// further check, and the create's backfill snapshot can race its landing.
//
// F-56 closes it by wiring `drain_writers()` into `create_index_v2` (after the
// barrier is raised, before the backfill snapshot) — the same call F-48 already
// makes from `SchemaActivationBarrierGuard::raise`. This test proves that wiring
// engages: the create BLOCKS on the drain while the in-flight fast-path writer
// is parked in the drain set.
//
// Determinism (mirrors `f48_drain_catches_writer_that_read_false_before_flag_went_up`
// in schema_activation_barrier_tests.rs): the F-48 test seam
// (`PostBarrierPreWriteHook`) parks the writer strictly AFTER its flag read and
// BEFORE its data-store write, with the writer already in the drain set
// (`enter_writer()` ran first). The create is then spawned and (post-fix) parks
// in `drain_writers()` until the writer is released.
//
// - UNFIXED (no `drain_writers()` in `create_index_v2`): the create runs to
//   completion (backfill + register + persist) WHILE the writer is still parked
//   pre-write → `is_finished()` is true → the assertion below FAILS.
// - FIXED: the create blocks in `drain_writers()` until the writer completes its
//   write and exits the drain set → `is_finished()` is false → PASSES.
//
// NOTE: this exercises the *wiring* of the drain (an interleaving the tokio
// scheduler can observe). The separate F-56 memory-ordering fix (Relaxed/Acquire
// → SeqCst on the four cross-atomic ops) closes a *weak-memory* reordering that
// no single-threaded tokio interleaving can reproduce — that is proven by the
// SeqCst argument in `writer_drain_barrier.rs` and guarded by the loom model in
// the same file.
// ============================================================================

#[tokio::test]
async fn f56_create_index_v2_drains_inflight_fast_path_writer() {
    let repo = make_repo();
    repo.add_table_for_test(TableConfig::new("people"));
    let tbl = repo.get_table("people").await.unwrap();
    let name_field = key_id(&tbl, "name").await;

    // One pre-existing row so the backfill has something to stream.
    let _alice = tbl
        .insert(&record_with_str(name_field, "Alice"))
        .await
        .unwrap();

    // Precondition: barrier down → lock-free fast path for an index2-only table.
    assert!(
        !tbl.needs_write_barrier(),
        "precondition: no barrier active → lock-free fast path"
    );

    // Install the F-48 test seam: park the FIRST writer strictly after its flag
    // read, before its write. The writer has already entered the drain set.
    let hook = Arc::new(PostBarrierPreWriteHook {
        reached: std::sync::atomic::AtomicUsize::new(0),
        resume: Notify::new(),
        armed: std::sync::atomic::AtomicBool::new(true),
    });
    TEST_POST_BARRIER_PRE_WRITE_HOOK
        .set(Arc::clone(&hook))
        .expect("hook installed once per test process");

    // 1. Spawn the writer. It enters the drain set, reads
    //    needs_write_barrier() == false, and parks at the seam — BEFORE its write.
    let tbl_w = tbl.clone();
    let writer =
        tokio::spawn(async move { tbl_w.insert(&record_with_str(name_field, "Bob")).await });

    // Rendezvous: the writer has parked (busy-poll `reached`, no sleeps).
    while hook.reached.load(std::sync::atomic::Ordering::SeqCst) == 0 {
        tokio::task::yield_now().await;
    }
    assert_eq!(
        tbl.count().await.unwrap(),
        1,
        "writer parked before its write — only the pre-existing row is present"
    );

    // 2. Spawn the create. It acquires unique_write_lock (uncontended: the
    //    fast-path writer holds NO lock), raises index2_create_barrier, and
    //    (post-fix) drains.
    let tbl_c = tbl.clone();
    let create_name_id = key_id(&tbl, "name").await;
    let create = tokio::spawn(async move {
        tbl_c
            .create_index_v2(&functional_lower_op("lower_name", "people", create_name_id))
            .await
    });

    // Give the create enough time to acquire the lock, raise the barrier, and
    // (post-fix) enter drain_writers(). On the unfixed code the create runs to
    // completion in well under this window.
    tokio::time::sleep(Duration::from_millis(80)).await;

    // 3. THE PROOF. The create must still be parked in drain_writers() because
    //    the writer is still in the drain set (active == 1).
    //    - UNFIXED: create already finished (no drain) → assertion FAILS.
    //    - FIXED: create blocked at drain_writers() → assertion PASSES.
    assert!(
        !create.is_finished(),
        "F-56: create_index_v2 must drain the in-flight fast-path writer (parked \
         in the drain set) before proceeding to its backfill snapshot. If this \
         fails, create_index_v2 finished without waiting — drain_writers() is \
         missing from the create path (the check-then-act gap is still open)."
    );

    // 4. Release the parked writer. It completes its write + index updates and
    //    exits the drain set (the WriterDrainGuard drops).
    hook.resume.notify_one();
    let bob = writer
        .await
        .unwrap()
        .expect("writer must complete once released");

    // 5. The create's drain returns (writer exited the drain set), the backfill
    //    now sees BOTH rows (Alice pre-existing + Bob just written), and the
    //    backend is registered.
    create
        .await
        .unwrap()
        .expect("create must complete once the writer finishes");

    // Sanity: both rows are indexed by the backfill (the drain ensured the
    // backfill snapshot was taken AFTER the in-flight writer landed).
    let bob_owners = functional_lookup(&tbl, key_id(&tbl, "lower_name").await, "bob").await;
    assert!(
        bob_owners.contains(bob.as_bytes()),
        "the in-flight writer's row must be backfilled into the new index"
    );
    let alice_owners = functional_lookup(&tbl, key_id(&tbl, "lower_name").await, "alice").await;
    assert_eq!(
        alice_owners.len(),
        1,
        "the pre-existing row must be backfilled into the new index"
    );
}
