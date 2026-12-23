//! Task #2202 — write-during-an-actual-multi-chunk-online-build test
//! (acceptance gap closure). Drives the FULL online CREATE INDEX pipeline
//! (#1087/#1089 Phase B+A → Phase C+D) on an MVCC + changefeed table, forces
//! the parallel chunked Phase A scan via `TEST_FORCE_PARALLEL_BACKFILL`, and
//! uses the deterministic `online_index_backfill_hook` pause seam (parks the
//! build after the first processed batch — NO sleeps, NO timing race) to
//! commit indexed-field writes DURING Phase A. Phase A's pinned scan must not
//! see them; the live write-hook captures them into the dirty-set and Phase C
//! catch-up must apply them, so the FINAL index lookups equal the post-write
//! table state exactly (insert AND update of an indexed field).
//!
//! Global-seam note: `TEST_FORCE_PARALLEL_BACKFILL` and `TEST_SPLIT_OVER_CALLS`
//! are crate-global `#[cfg(test)]` state; this test is `#[serial_test::serial]`.

use std::collections::BTreeMap;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::Arc;

use futures::StreamExt;
use shamir_index::base_index::index_definition::IndexDefinition;
use shamir_index::base_index::index_info_item::IndexInfoItem;
use shamir_index::IndexState;
use shamir_storage::error::DbError;
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::{RecordKey, Store};
use shamir_tunables::store_defaults::MAX_SCAN_WORKERS;
use shamir_tx::{MvccStore, RepoTxGate, Retention};
use shamir_types::core::interner::{InternerKey, TouchInd};
use shamir_types::types::common::new_map;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;

use crate::index2_backfill_hook::BackfillPauseHook;
use crate::table_manager::accessors::chunked_snapshot_scan::{
    split_over_chunks_for_test, TEST_SPLIT_OVER_CALLS,
};
use crate::table_manager::backfill_record_scan::TEST_FORCE_PARALLEL_BACKFILL;
use crate::table_manager::TableManager;

/// Online-build-capable fixture: MVCC store with retained history + the
/// changefeed gate that makes `create_index` take the RFC-v3 online path.
async fn make_online_table() -> (TableManager, Arc<MvccStore>) {
    let data: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let info: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let history: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let gate = Arc::new(RepoTxGate::fresh());
    let mvcc = Arc::new(MvccStore::new(history, Arc::clone(&gate)));
    mvcc.set_retention(Retention::keep_history()).unwrap();
    let base = TableManager::create("t".into(), data, info).await.unwrap();
    (
        base.with_mvcc_store(Arc::clone(&mvcc))
            .with_changefeed(gate),
        mvcc,
    )
}

async fn intern_field(tbl: &TableManager, field: &str) -> InternerKey {
    let interner = tbl.interner().get().await.unwrap();
    let key = interner.touch_ind(field).unwrap().into_key();
    tbl.interner().persist().await.unwrap();
    key
}

async fn insert_with_value(tbl: &TableManager, field: &str, value: &str) -> RecordId {
    let key = intern_field(tbl, field).await;
    let mut m = new_map();
    m.insert(key, InnerValue::Str(value.to_string()));
    tbl.insert(&InnerValue::Map(m)).await.unwrap()
}

/// Deterministic 16-byte `RecordId`: byte 0 clusters the key at the very
/// bottom (0x00) or top (0xFF) of the key space; byte 15 disambiguates.
fn explicit_record_id(cluster: u8, index: u8) -> RecordId {
    let mut bytes = [0u8; 16];
    bytes[0] = cluster;
    bytes[15] = index;
    RecordId(bytes)
}

/// Write `{field: value}` under an EXPLICIT record id directly into MVCC
/// (the same pattern as the equivalence-test explicit-key fixtures).
async fn insert_with_explicit_id(
    mvcc: &Arc<MvccStore>,
    field_key: &InternerKey,
    id: RecordId,
    value: &str,
) {
    let mut m = new_map();
    m.insert(field_key.clone(), InnerValue::Str(value.to_string()));
    mvcc.set_versioned(
        RecordKey::from_slice(id.as_bytes()),
        InnerValue::Map(m).to_bytes().unwrap(),
    )
    .await
    .unwrap();
}

async fn set_value(tbl: &TableManager, rid: RecordId, field: &str, value: &str) {
    let key = intern_field(tbl, field).await;
    let mut m = new_map();
    m.insert(key, InnerValue::Str(value.to_string()));
    tbl.set(rid, &InnerValue::Map(m)).await.unwrap();
}

async fn interned_id(tbl: &TableManager, name: &str) -> u64 {
    let interner = tbl.interner().get().await.unwrap();
    match interner.touch_ind(name).unwrap() {
        TouchInd::Exists(k) | TouchInd::New(k) => k.id(),
    }
}

/// Posting sets of the finished index for each probed value.
async fn observe_postings(
    tbl: &TableManager,
    index: &str,
    values: &[&str],
) -> BTreeMap<String, Vec<RecordId>> {
    let name_id = interned_id(tbl, index).await;
    let mut out = BTreeMap::new();
    for v in values {
        let probe = [InnerValue::Str((*v).to_string())];
        let ids = tbl
            .index_manager_ref()
            .lookup_by_index(name_id, &probe)
            .await
            .unwrap();
        // `lookup_by_index` is `Option<Arc<[RecordId]>>` — unwrap EXPLICITLY
        // before iterating (reviewer finding #1). `None` is the reader-drain
        // window and must NOT silently pass this oracle — fail the probe.
        let ids: Vec<RecordId> = ids
            .unwrap_or_else(|| {
                panic!("posting probe for '{v}' must not land in a reader-drain window")
            })
            .iter()
            .copied()
            .collect();
        out.insert((*v).to_string(), ids);
    }
    out
}

/// IndexDefinition for the single "tag" path (p1087 pattern).
async fn build_tag_index_def(tbl: &TableManager, name: &str) -> IndexDefinition {
    let idx_name = interned_id(tbl, name).await;
    let path_key = interned_id(tbl, "tag").await;
    IndexDefinition {
        name_interned: idx_name,
        paths: vec![IndexInfoItem::new(vec![path_key])],
        state: IndexState::Building,
        instance_epoch: 0,
    }
}

#[tokio::test]
#[serial_test::serial]
async fn write_during_multi_chunk_online_phase_a_is_caught_up_in_final_index() {
    let (tbl, mvcc) = make_online_table().await;

    // Six pre-existing rows at EXPLICIT record ids at the bottom and the
    // top of the key space (three each). `split_over` splits INSIDE the
    // probed first/last history keys, so the chunk placement is not assumed:
    // the occupancy of the actual split is asserted below before the build
    // starts, which makes the Phase A scan an observed MULTI-CHUNK scan. The
    // fixture is built with direct MVCC writes; explicit-id writes bypass
    // `insert`, so the record counter is set to 6 (the real row count and
    // the estimate `split_over` needs). The late insert/update below still
    // go through the real TableManager write APIs.
    let field_key = intern_field(&tbl, "tag").await;
    let mut pre: Vec<(String, RecordId)> = Vec::new();
    for (i, v) in ["a", "b", "c"].iter().enumerate() {
        let rid = explicit_record_id(0x00, (i + 1) as u8);
        insert_with_explicit_id(&mvcc, &field_key, rid, v).await;
        pre.push((v.to_string(), rid));
    }
    for (i, v) in ["d", "e", "f"].iter().enumerate() {
        let rid = explicit_record_id(0xFF, (i + 1) as u8);
        insert_with_explicit_id(&mvcc, &field_key, rid, v).await;
        pre.push((v.to_string(), rid));
    }
    // The chunked gate requires an empty overlay — drain the pre-writes.
    mvcc.drain_to_history().await.unwrap();
    tbl.counter().set(6).await.unwrap();

    // Occupancy proof over the ACTUAL probed-bounds split: more than one
    // chunk, and the bottom and the top cluster in different chunks.
    let chunks = split_over_chunks_for_test(&mvcc, 6, MAX_SCAN_WORKERS).await;
    assert!(
        chunks.len() > 1,
        "probed-bounds split must yield multiple chunks (estimate 6), got {}",
        chunks.len()
    );
    let chunk_of = |id: &RecordId| -> usize {
        chunks
            .iter()
            .position(|chunk| chunk.contains(id.as_bytes()))
            .expect("fixture id must fall inside some chunk")
    };
    assert_ne!(
        chunk_of(&pre[0].1),
        chunk_of(&pre[5].1),
        "bottom-cluster and top-cluster ids must land in different chunks"
    );

    TEST_FORCE_PARALLEL_BACKFILL.store(true, Relaxed);
    TEST_SPLIT_OVER_CALLS.store(0, Relaxed);
    let hook = Arc::new(BackfillPauseHook::new());
    tbl.online_index_backfill_hook
        .store(Some(Arc::clone(&hook)));

    let index_def = build_tag_index_def(&tbl, "tag_idx").await;
    let tag_idx_id = index_def.name_interned;
    let build_tbl = tbl.clone();
    let def_for_task = index_def.clone();
    // The real online pipeline, driven at test granularity (p1087/p1088
    // pattern): batch_size 2 so the 6-row fixture yields 3 Phase-A batches —
    // `create_index` hardcodes 1000, which would make the after-first-batch
    // pause hook unreachable with a small fixture. Phase B+A → C+D is the
    // SAME sequence `create_index` runs on a changefeed table.
    let build = tokio::spawn(async move {
        let permit = build_tbl.write_domain.admit().await.unwrap();
        let phase_ba = build_tbl
            .phase_b_a_backfill("tag_idx", def_for_task, 2, &permit)
            .await
            .unwrap()
            .expect("online build must be available (mvcc + changefeed)");
        build_tbl
            .phase_c_d_catchup_and_publish(tag_idx_id, phase_ba, &permit)
            .await
            .unwrap();
    });

    // Deterministic park mid-Phase-A (after the first processed batch).
    hook.wait_until_parked().await;

    // Commit indexed-field writes DURING Phase A: one INSERT of a new
    // indexed value and one UPDATE flipping an existing row's indexed value.
    let _late = insert_with_value(&tbl, "tag", "late").await;
    let pre_b_rid = pre.iter().find(|(v, _)| v.as_str() == "b").map(|(_, r)| *r);
    let pre_b_rid = pre_b_rid.expect("fixture row 'b' must exist");
    set_value(&tbl, pre_b_rid, "tag", "b_moved").await;

    // Resume; the build finishes Phase A at its pin, then Phase C drains the
    // dirty-set and Phase D publishes.
    hook.release();
    build
        .await
        .expect("online create_index task must not panic");
    TEST_FORCE_PARALLEL_BACKFILL.store(false, Relaxed);
    tbl.online_index_backfill_hook.store(None);

    // The build really ran the parallel chunked Phase A branch.
    assert!(
        TEST_SPLIT_OVER_CALLS.load(Relaxed) >= 1,
        "online Phase A must have run the multi-chunk parallel scan"
    );
    assert!(tbl.index_exists("tag_idx").await, "index must be live");
    let def = tbl
        .index_manager_ref()
        .iter_indexes()
        .find(|d| d.name_interned == tag_idx_id)
        .expect("regular index must be registered");
    assert!(
        matches!(def.state, IndexState::Ready),
        "published build must be Ready, got {:?}",
        def.state
    );

    // Final lookups must equal the POST-WRITE table state. The expected
    // postings are built INDEPENDENTLY by scanning the final table through
    // `list_stream` and decoding each live row's indexed value through the
    // tag `InternerKey` — no reliance on the fixture bookkeeping (reviewer
    // finding #5). Every observed live value is compared against that map;
    // the pre-update value `b` (absent from the table) is probed separately
    // and asserted EMPTY.
    let tag_key = intern_field(&tbl, "tag").await;
    let mut expected: BTreeMap<String, Vec<RecordId>> = BTreeMap::new();
    let stream = tbl.list_stream(1000);
    futures::pin_mut!(stream);
    while let Some(batch) = stream.next().await {
        for (id, cow) in batch.unwrap() {
            let value = cow.into_inner().unwrap();
            if let InnerValue::Map(m) = &value {
                if let Some(InnerValue::Str(s)) = m.get(&tag_key) {
                    expected.entry(s.clone()).or_default().push(id);
                }
            }
        }
    }
    for ids in expected.values_mut() {
        ids.sort();
    }
    let mut probe_values: Vec<String> = expected.keys().cloned().collect();
    if !probe_values.iter().any(|v| v == "b") {
        probe_values.push("b".to_string());
    }
    let probe_refs: Vec<&str> = probe_values.iter().map(String::as_str).collect();
    let observed = observe_postings(&tbl, "tag_idx", &probe_refs).await;
    let mut observed_without_b = observed.clone();
    observed_without_b.remove("b");
    assert_eq!(
        observed_without_b, expected,
        "final index must equal the post-write table state (dirty-set catch-up)"
    );
    assert!(
        observed.get("b").unwrap().is_empty(),
        "the pre-update value 'b' must have NO postings after the update"
    );
}

/// Task #2202 (reviewer finding #3): a physical key that is NOT a 16-byte
/// record id, written straight into MVCC history, must FAIL the real online
/// CREATE path (Phase B+A) closed with an Internal error CONTAINING the
/// pre-#2202 low-level text `Failed to parse RecordId from key` (the
/// contextualized error wraps it), leaving NO Ready index. Verified for
/// BOTH scan branches: the small-estimate serial fallback and the
/// forced-parallel chunked branch.
#[tokio::test]
#[serial_test::serial]
async fn malformed_key_fails_online_build_closed_with_old_error_and_no_ready() {
    for force_parallel in [false, true] {
        let (tbl, mvcc) = make_online_table().await;
        // One valid row so the scan has content to read before the bad key.
        insert_with_value(&tbl, "tag", "ok").await;
        // Invalid-length key written DIRECTLY into MVCC + history (the
        // explicit-key fixture pattern; drain puts it in history).
        let mut m = new_map();
        let key = intern_field(&tbl, "tag").await;
        m.insert(key, InnerValue::Str("corrupt".to_string()));
        mvcc.set_versioned(
            RecordKey::from_slice(b"not-a-record-id"),
            InnerValue::Map(m).to_bytes().unwrap(),
        )
        .await
        .unwrap();
        mvcc.drain_to_history().await.unwrap();
        tbl.counter().set(2).await.unwrap();

        TEST_FORCE_PARALLEL_BACKFILL.store(force_parallel, Relaxed);
        TEST_SPLIT_OVER_CALLS.store(0, Relaxed);
        let index_def = build_tag_index_def(&tbl, "tag_idx").await;
        let tag_idx_id = index_def.name_interned;
        let permit = tbl.write_domain.admit().await.unwrap();
        let result = tbl
            .phase_b_a_backfill("tag_idx", index_def, 2, &permit)
            .await;
        TEST_FORCE_PARALLEL_BACKFILL.store(false, Relaxed);

        // The parallel branch really ran when forced; the serial branch
        // really did not.
        if force_parallel {
            assert!(
                TEST_SPLIT_OVER_CALLS.load(Relaxed) >= 1,
                "forced run must drive the chunked parallel Phase A scan"
            );
        } else {
            assert_eq!(
                TEST_SPLIT_OVER_CALLS.load(Relaxed),
                0,
                "unforced small-estimate run must stay on the serial Phase A scan"
            );
        }

        match result {
            Ok(None) => panic!("online build must be available (mvcc + changefeed)"),
            Ok(Some(_)) => panic!("a malformed record key must FAIL the online backfill"),
            Err(DbError::Internal(msg)) => {
                assert!(
                    msg.contains("Failed to parse RecordId from key"),
                    "contextual Internal error must preserve the pre-#2202 low-level \
                     text, got: {msg}"
                );
            }
            Err(other) => panic!("expected contextual DbError::Internal, got: {other:?}"),
        }

        // No Ready state anywhere: the definition stays Building and the
        // planner-visible Ready set is empty (a Building definition IS
        // registered by Phase B, so `index_exists` may be true — the
        // assertion here is on READY state, not existence).
        assert!(
            tbl.index_manager_ref()
                .iter_indexes_ready()
                .next()
                .is_none(),
            "no index may be in Ready state after the failed online build"
        );
        let def = tbl
            .index_manager_ref()
            .iter_indexes()
            .find(|d| d.name_interned == tag_idx_id)
            .expect("the Building definition remains registered for recovery");
        assert!(
            matches!(def.state, IndexState::Building),
            "the failed build must stay Building, got {:?}",
            def.state
        );
    }
}
