//! F-53b Step 2 (#878) — AsOf-aware cursor index-seek: production-path tests.
//!
//! Ports F-53b Step 1's spike tests (`f53b_cursor_seek_spike_tests.rs`) from
//! the test-local `asof_index_seek_spike` helper to the PRODUCTION `read()`
//! path — `Temporal::AsOf` + `Pagination::After` (the shape
//! `try_plan_keyset_seek` requires, now also accepted by the AsOf arm wired
//! in `read_as_of`). Asserts the `QueryStats::index_used` label switches to
//! the seek path (`sorted_idx_<n>_asof_keyset`) and `records_scanned` drops
//! to `O(page_size)`, not just that the results match.
//!
//! ## What each test proves
//!
//! - `asof_seek_asc_pages_match_baseline` — with NO concurrent write since
//!   the pin, the seek arm yields BYTE-IDENTICAL pages to the full-scan
//!   baseline across 3 pages, at `O(page_size)` seek cost per page instead
//!   of `O(N)`. `index_used` is the seek label.
//!
//! - `asof_seek_desc_parity` — DESC direction: same proof, reversed walk.
//!
//! - `asof_seek_gate_fallback_on_concurrent_insert` — concurrent INSERT
//!   after the pin advances the high-water; the seek arm DECLINES and the
//!   result equals the baseline (insert excluded by `get_at == None`).
//!   Proves the gate is bumped on creates.
//!
//! - `asof_seek_gate_fallback_on_concurrent_update` — concurrent UPDATE to
//!   the indexed field after the pin advances the high-water; the seek arm
//!   declines and the row appears at its OLD (pinned) position. Proves the
//!   gate prevents the spike's negative-test failure modes from reaching a
//!   real cursor.
//!
//! - `asof_seek_gate_fallback_on_concurrent_delete` — same but with DELETE.

use crate::read_asof_seek::{SeekLoopPreIterHook, TEST_SEEK_LOOP_PRE_ITER_HOOK};
use crate::support::test_seams::test_support::filter_field_target::{field_target, id_path};
use crate::TableManager;
use shamir_engine_query::query::filter::eval_context::FilterContext;
use shamir_engine_query::query::read::{QueryRecord, QueryResult};
use shamir_query_types::filter::{Filter, FilterValue};
use shamir_query_types::read::select::Select;
use shamir_query_types::read::{
    AggFunc, AggregateField, At, OrderBy, OutputSlot, Pagination, ReadQuery, SelectItem, Temporal,
};
use shamir_query_types::write::DVal;
use shamir_storage::error::{DbError, DbResult};
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::{RecordKey, Store};
use shamir_tx::{MvccStore, RepoTxGate, Retention};
use shamir_types::core::interner::Interner;
use shamir_types::types::common::new_map;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::{InnerValue, QueryValue};
use std::sync::atomic::{AtomicBool, AtomicUsize};
use std::sync::Arc;

// ─────────────────────────────────────────────────────────────────────────────
// Harness — MVCC table with a single-column sorted index on `score` (Int).
// Mirrors the spike's `make_mvcc_score_table` exactly.
// ─────────────────────────────────────────────────────────────────────────────

async fn make_mvcc_score_table() -> (TableManager, Arc<MvccStore>, Arc<RepoTxGate>) {
    let data: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let info: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let history: Arc<dyn Store> = Arc::new(InMemoryStore::new());

    let base = TableManager::create("t".into(), Arc::clone(&data), Arc::clone(&info))
        .await
        .unwrap();

    let gate = Arc::new(RepoTxGate::fresh());
    let mvcc = Arc::new(MvccStore::new(history, Arc::clone(&gate)));
    // Keep full history so pinned-version values survive vacuum.
    mvcc.set_retention(Retention::keep_history()).unwrap();

    let tbl = base
        .with_mvcc_store(Arc::clone(&mvcc))
        .with_changefeed(Arc::clone(&gate));
    // Single-column ORDER BY index on `score` — the target case. NON-covering
    // (no INCLUDES), so postings carry NO covering-projection version stamp.
    // The mechanism is `MvccStore::version_of`, not the envelope stamp.
    tbl.create_sorted_index("score_idx", &["score"])
        .await
        .unwrap();
    (tbl, mvcc, gate)
}

/// Insert `{score, label}` and return the assigned RecordId + commit version.
async fn insert_score(
    tbl: &TableManager,
    mvcc: &MvccStore,
    score: i64,
    label: &str,
) -> (RecordId, u64) {
    let interner = tbl.interner().get().await.unwrap();
    let score_key = interner.touch_ind("score").unwrap().into_key();
    let label_key = interner.touch_ind("label").unwrap().into_key();
    tbl.interner().persist().await.unwrap();

    let mut m = new_map();
    m.insert(score_key, InnerValue::Int(score));
    m.insert(label_key, InnerValue::Str(label.to_owned()));
    let rec = InnerValue::Map(m);

    let id = tbl.insert(&rec).await.unwrap();
    let v = mvcc.version_of(&id.to_bytes());
    (id, v)
}

/// The cursor's pinned snapshot version = the MVCC high-water mark after the
/// initial inserts.
fn pinned_at(gate: &RepoTxGate) -> u64 {
    gate.last_committed()
}

/// `score` (i64) per row in result order (slot-keyed seek rows, name-keyed
/// local rows).
fn row_score(record: &QueryRecord) -> Option<i64> {
    match record {
        QueryRecord::Projection(slots, _) => match slots.get(&OutputSlot(0)) {
            Some(DVal::Int(v)) => Some(*v),
            _ => None,
        },
        QueryRecord::Inserted(rec) => rec.fields.get("score").and_then(QueryValue::as_i64),
        QueryRecord::Direct(value) => value.get("score").and_then(QueryValue::as_i64),
        _ => None,
    }
}

fn baseline_scores(result: &QueryResult) -> Vec<i64> {
    result.records.iter().filter_map(row_score).collect()
}

/// The `_id` of a row, for the `after_id` tie-breaker across pages.
fn row_id(record: &QueryRecord) -> Option<RecordId> {
    match record {
        QueryRecord::Inserted(rec) => rec.id,
        QueryRecord::Full(_, id) | QueryRecord::Projection(_, id) => *id,
        _ => None,
    }
}

/// Seek AsOf query (ASC): the shape that triggers the seek arm.
fn seek_query_asc(
    interner: &Interner,
    seek: i64,
    limit: u64,
    pinned: u64,
    after_id: Option<RecordId>,
) -> ReadQuery {
    let mut q = ReadQuery::new("t")
        .select(Select::fields([field_target(interner, "score")]))
        .order_by(OrderBy::asc(field_target(interner, "score")))
        .pagination(Pagination::after_with_id(
            vec![DVal::Int(seek)],
            Some(limit),
            after_id,
        ));
    q.temporal = Temporal::AsOf {
        at: At::Version(pinned),
    };
    q
}

/// Build a seek AsOf query for DESC direction.
fn seek_query_desc(
    interner: &Interner,
    seek: i64,
    limit: u64,
    pinned: u64,
    after_id: Option<RecordId>,
) -> ReadQuery {
    let mut q = ReadQuery::new("t")
        .select(Select::fields([field_target(interner, "score")]))
        .order_by(OrderBy::desc(field_target(interner, "score")))
        .pagination(Pagination::after_with_id(
            vec![DVal::Int(seek)],
            Some(limit),
            after_id,
        ));
    q.temporal = Temporal::AsOf {
        at: At::Version(pinned),
    };
    q
}

/// Assert the result used the AsOf seek arm (`_asof_keyset` label).
fn assert_seek_path(result: &QueryResult) {
    let label = result
        .stats
        .as_ref()
        .and_then(|s| s.index_used.as_deref())
        .unwrap_or("<none>");
    assert!(
        label.ends_with("_asof_keyset"),
        "expected the AsOf keyset seek path, got index_used = {label:?}"
    );
}

/// Assert the result used the full-scan AsOf path (`temporal_asof` label).
fn assert_fullscan_path(result: &QueryResult) {
    let label = result
        .stats
        .as_ref()
        .and_then(|s| s.index_used.as_deref())
        .unwrap_or("<none>");
    assert!(
        label == "temporal_asof",
        "expected the full-scan temporal_asof path (gate fallback), got index_used = {label:?}"
    );
}

// ─────────────────────────────────────────────────────────────────────────────
// GREEN — production seek arm: ASC, 3 pages, no concurrent writes. The
// one-way-ratchet gate only passes when no write has touched the index
// since the pin; a concurrent write falls back to the full scan (below).
// ─────────────────────────────────────────────────────────────────────────────

/// No concurrent write since the pin: the seek arm matches the full-scan
/// baseline byte-for-byte across 3 pages at O(page_size) per page.
#[tokio::test]
async fn asof_seek_asc_pages_match_baseline() {
    let (tbl, mvcc, gate) = make_mvcc_score_table().await;
    // 30 rows: scores 0,10,...,290 ⇒ pages [0-90],[100-190],[200-290].
    for s in (0..30).map(|i| i * 10) {
        let _ = insert_score(&tbl, &mvcc, s, &format!("r{s}")).await;
    }
    let pinned = pinned_at(&gate);

    let interner = tbl.interner().get().await.unwrap();
    let refs = new_map();
    let ctx = FilterContext::new(interner, &refs);

    let page_size = 10u64;
    let mut all_seek_scores: Vec<i64> = Vec::new();
    let mut all_seek_scanned: u64 = 0;
    let mut all_baseline_scanned: u64 = 0;

    let mut seek_val = i64::MIN;
    let mut after_id = None;

    for page_num in 1..=3u64 {
        let q = seek_query_asc(interner, seek_val, page_size, pinned, after_id);
        let p = tbl.read(&q, &ctx).await.unwrap();
        assert_seek_path(&p);
        let scanned = p.stats.as_ref().unwrap().records_scanned;
        assert!(
            scanned <= page_size,
            "page {page_num} records_scanned must be ~page_size; got {scanned}"
        );
        all_seek_scanned += scanned;
        all_seek_scores.extend(baseline_scores(&p));

        // Baseline comparison: full-scan query at the pinned version.
        // Use the same LIMIT to compare this page's slice.
        let bq = baseline_asc_page(interner, seek_val, page_size, pinned);
        let b = tbl.read(&bq, &ctx).await.unwrap();
        all_baseline_scanned += b.stats.as_ref().unwrap().records_scanned;
        assert_eq!(
            baseline_scores(&p),
            baseline_scores(&b),
            "page {page_num}: seek must match baseline"
        );

        // Thread the tie-breaker for the next page.
        if let Some(last) = p.records.last() {
            seek_val = row_score(last).unwrap();
            after_id = row_id(last);
        }
    }

    // Every original row appears exactly once across the 3 pages, in order.
    assert_eq!(
        all_seek_scores,
        (0..30).map(|i| i * 10).collect::<Vec<_>>(),
        "all 30 rows in order"
    );
    // The asymptotic win: seek cumulative cost is O(pages × page_size), the
    // baseline is O(pages × N).
    assert!(
        all_seek_scanned < all_baseline_scanned,
        "cumulative seek cost ({all_seek_scanned}) must beat baseline ({all_baseline_scanned})"
    );

    // Page 4 must be EMPTY.
    let q4 = seek_query_asc(interner, seek_val, page_size, pinned, after_id);
    let p4 = tbl.read(&q4, &ctx).await.unwrap();
    assert!(
        p4.records.is_empty(),
        "page 4 must be empty; got {} rows",
        p4.records.len()
    );
}

/// Baseline full-scan ASC page: boundary + OFFSET 1 mirror the seek's
/// "strictly after" semantics.
fn baseline_asc_page(interner: &Interner, seek_score: i64, limit: u64, pinned: u64) -> ReadQuery {
    let offset = if seek_score == i64::MIN { 0 } else { 1 };
    let mut q = ReadQuery::new("t")
        .select(Select::fields([field_target(interner, "score")]))
        .order_by(OrderBy::asc(field_target(interner, "score")))
        .limit(limit)
        .offset(offset);
    q.temporal = Temporal::AsOf {
        at: At::Version(pinned),
    };
    if seek_score != i64::MIN {
        q.r#where = Some(Filter::Gte {
            field: field_target(interner, "score"),
            value: FilterValue::Int(seek_score),
        });
    }
    q
}

// ─────────────────────────────────────────────────────────────────────────────
// DESC parity — the seek arm walks the index in reverse.
// ─────────────────────────────────────────────────────────────────────────────

/// DESC direction: the production seek arm walks the index high→low and
/// produces pages in score-DESC order, with the same `O(page_size)` cost.
#[tokio::test]
async fn asof_seek_desc_parity() {
    let (tbl, mvcc, gate) = make_mvcc_score_table().await;
    for s in (0..30).map(|i| i * 10) {
        let _ = insert_score(&tbl, &mvcc, s, &format!("r{s}")).await;
    }
    let pinned = pinned_at(&gate);

    let interner = tbl.interner().get().await.unwrap();
    let refs = new_map();
    let ctx = FilterContext::new(interner, &refs);

    let page_size = 10u64;

    // DESC first page: seek from i64::MAX so every real score is strictly
    // before it (DESC walks high→low).
    let q1 = seek_query_desc(interner, i64::MAX, page_size, pinned, None);
    let p1 = tbl.read(&q1, &ctx).await.unwrap();
    assert_seek_path(&p1);
    // DESC order: 290, 280, ..., 200.
    assert_eq!(
        baseline_scores(&p1),
        (20..30).rev().map(|i| i * 10).collect::<Vec<_>>(),
        "page 1 DESC scores"
    );
    let p1_scanned = p1.stats.as_ref().unwrap().records_scanned;
    assert!(
        p1_scanned <= page_size,
        "page 1 DESC records_scanned must be ~page_size; got {p1_scanned}"
    );

    // Thread the tie-breaker.
    let last_id_1 = row_id(p1.records.last().unwrap()).unwrap();
    let last_score_1 = row_score(p1.records.last().unwrap()).unwrap();

    // Page 2 DESC: 190, 180, ..., 100.
    let q2 = seek_query_desc(interner, last_score_1, page_size, pinned, Some(last_id_1));
    let p2 = tbl.read(&q2, &ctx).await.unwrap();
    assert_seek_path(&p2);
    assert_eq!(
        baseline_scores(&p2),
        (10..20).rev().map(|i| i * 10).collect::<Vec<_>>(),
        "page 2 DESC scores"
    );

    // Page 3 DESC: 90, 80, ..., 0.
    let last_id_2 = row_id(p2.records.last().unwrap()).unwrap();
    let last_score_2 = row_score(p2.records.last().unwrap()).unwrap();
    let q3 = seek_query_desc(interner, last_score_2, page_size, pinned, Some(last_id_2));
    let p3 = tbl.read(&q3, &ctx).await.unwrap();
    assert_seek_path(&p3);
    assert_eq!(
        baseline_scores(&p3),
        (0..10).rev().map(|i| i * 10).collect::<Vec<_>>(),
        "page 3 DESC scores"
    );
}

// ─────────────────────────────────────────────────────────────────────────────
// GATE FALLBACK — concurrent INSERT / UPDATE / DELETE trips the gate → full
// scan. The gate is bumped on EVERY mutation and is a one-way ratchet: it
// cannot distinguish a safe INSERT-after-pin from an unsafe UPDATE/DELETE,
// so it conservatively declines on ANY mutation; the full scan is correct.
// ─────────────────────────────────────────────────────────────────────────────

/// A concurrent INSERT after the pin advances the high-water; the seek arm
/// DECLINES (proves the gate is bumped on creates).
#[tokio::test]
async fn asof_seek_gate_fallback_on_concurrent_insert() {
    let (tbl, mvcc, gate) = make_mvcc_score_table().await;
    for s in (0..30).map(|i| i * 10) {
        let _ = insert_score(&tbl, &mvcc, s, &format!("r{s}")).await;
    }
    let pinned = pinned_at(&gate);
    let idx_name = tbl.sorted_indexes().iter_indexes()[0].name_interned;
    assert!(
        tbl.sorted_indexes().last_mutation_version(idx_name) <= pinned,
        "pre-condition: gate must pass before the concurrent write"
    );

    // INSERT after the pin.
    let (_ins_id, ins_v) = insert_score(&tbl, &mvcc, 125, "late125").await;
    assert!(ins_v > pinned);
    assert!(
        tbl.sorted_indexes().last_mutation_version(idx_name) > pinned,
        "post-insert: gate must have advanced past the pin"
    );

    let interner = tbl.interner().get().await.unwrap();
    let refs = new_map();
    let ctx = FilterContext::new(interner, &refs);

    // The gate has advanced past the pin: the seek arm must DECLINE.
    let q = seek_query_asc(interner, i64::MIN, 100, pinned, None);
    let result = tbl.read(&q, &ctx).await.unwrap();
    assert_fullscan_path(&result);
    // The late insert must NOT appear.
    assert!(
        !baseline_scores(&result).contains(&125),
        "gate fallback (full scan) must exclude the post-pin insert"
    );
    assert_eq!(
        baseline_scores(&result).len(),
        30,
        "exactly 30 pinned-version rows"
    );
}

/// A concurrent UPDATE to the indexed field after the pin advances the
/// high-water; the seek arm declines and the row appears at its OLD (pinned)
/// position — the gate prevents the spike's failure modes.
#[tokio::test]
async fn asof_seek_gate_fallback_on_concurrent_update() {
    let (tbl, mvcc, gate) = make_mvcc_score_table().await;
    // 5 rows: scores 10,20,30,40,50.
    let mut ids = Vec::new();
    for s in [10, 20, 30, 40, 50] {
        ids.push(insert_score(&tbl, &mvcc, s, &format!("r{s}")).await.0);
    }
    let pinned = pinned_at(&gate);
    let idx_name = tbl.sorted_indexes().iter_indexes()[0].name_interned;
    let score_id = {
        let interner = tbl.interner().get().await.unwrap();
        interner.touch_ind("score").unwrap().key().id()
    };
    // UPDATE the score-30 row to score-35 AFTER the pin (moves its posting
    // from the 30 position to the 35 position).
    let row30 = find_row_with_score(&mvcc, &ids, 30, pinned, score_id).await;
    let mut m = new_map();
    m.insert(
        shamir_types::core::interner::InternerKey::new(score_id),
        InnerValue::Int(35),
    );
    let label_id = {
        let interner = tbl.interner().get().await.unwrap();
        interner.touch_ind("label").unwrap().key().id()
    };
    m.insert(
        shamir_types::core::interner::InternerKey::new(label_id),
        InnerValue::Str("r30→35".to_owned()),
    );
    tbl.set(row30, &InnerValue::Map(m)).await.unwrap();
    assert!(
        tbl.sorted_indexes().last_mutation_version(idx_name) > pinned,
        "post-update: gate must have advanced past the pin"
    );

    let interner = tbl.interner().get().await.unwrap();
    let refs = new_map();
    let ctx = FilterContext::new(interner, &refs);

    // The gate has advanced past the pin: the seek arm must DECLINE.
    let q = seek_query_asc(interner, i64::MIN, 100, pinned, None);
    let result = tbl.read(&q, &ctx).await.unwrap();
    assert_fullscan_path(&result);
    // Baseline: the row is STILL at score 30 (its pinned value).
    assert_eq!(
        baseline_scores(&result),
        vec![10, 20, 30, 40, 50],
        "gate fallback must return the row at its OLD (pinned) position"
    );
}

/// A concurrent DELETE after the pin advances the high-water; the seek arm
/// declines and the full scan returns the row via tombstone-inclusive
/// enumeration.
#[tokio::test]
async fn asof_seek_gate_fallback_on_concurrent_delete() {
    let (tbl, mvcc, gate) = make_mvcc_score_table().await;
    let mut ids = Vec::new();
    for s in [10, 20, 30, 40, 50] {
        ids.push(insert_score(&tbl, &mvcc, s, &format!("r{s}")).await.0);
    }
    let pinned = pinned_at(&gate);
    let idx_name = tbl.sorted_indexes().iter_indexes()[0].name_interned;
    let score_id = {
        let interner = tbl.interner().get().await.unwrap();
        interner.touch_ind("score").unwrap().key().id()
    };

    // DELETE the score-30 row AFTER the pin.
    let row30 = find_row_with_score(&mvcc, &ids, 30, pinned, score_id).await;
    tbl.delete(row30).await.unwrap();
    assert!(
        tbl.sorted_indexes().last_mutation_version(idx_name) > pinned,
        "post-delete: gate must have advanced past the pin"
    );

    let interner = tbl.interner().get().await.unwrap();
    let refs = new_map();
    let ctx = FilterContext::new(interner, &refs);

    // The gate has advanced: the seek arm must DECLINE.
    let q = seek_query_asc(interner, i64::MIN, 100, pinned, None);
    let result = tbl.read(&q, &ctx).await.unwrap();
    assert_fullscan_path(&result);
    // Baseline: the row STILL existed at pin (tombstone is post-pin).
    assert_eq!(
        baseline_scores(&result),
        vec![10, 20, 30, 40, 50],
        "gate fallback must return the deleted-after-pin row at its pinned value"
    );
}

// ─────────────────────────────────────────────────────────────────────────────
// Helpers
// ─────────────────────────────────────────────────────────────────────────────

/// Find the record id whose AS-OF value at `pinned` has `score == target`.
async fn find_row_with_score(
    mvcc: &MvccStore,
    ids: &[RecordId],
    target: i64,
    pinned: u64,
    score_id: u64,
) -> RecordId {
    for id in ids {
        if let Some(bytes) = mvcc.get_at(&id.to_bytes(), pinned).await.unwrap() {
            if score_from_bytes(&bytes, score_id) == Some(target) {
                return *id;
            }
        }
    }
    panic!("no row with score {target}");
}

/// Extract the `score` (i64) from a materialised AS-OF record byte buffer.
fn score_from_bytes(bytes: &bytes::Bytes, score_id: u64) -> Option<i64> {
    let view = shamir_types::record_view::RecordView::new(bytes).ok()?;
    match view.get_by_id(score_id)? {
        shamir_types::record_view::RecordValue::Int(i) => Some(i),
        _ => None,
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// F-58 (#884) — mid-scan TOCTOU: DELETE during the parked seek walk. The
// hook parks the walk AFTER the entry gate but BEFORE the first iteration;
// PRE-FIX the page silently misses the deleted row (the classifier cannot
// see a vanished posting); POST-FIX the post-scan re-check detects the
// advanced high-water and falls back to the correct full scan.
// ─────────────────────────────────────────────────────────────────────────────

/// F-58: a DELETE landing DURING the seek walk removes a posting the walk
/// has not yet reached; the post-scan re-check falls back to the full scan,
/// which returns the deleted-after-pin row at its pinned position. RED
/// (pre-fix): [10, 20, 40]; GREEN: [10, 20, 30].
#[tokio::test]
async fn f58_post_check_catches_mid_scan_delete() {
    let (tbl, mvcc, gate) = make_mvcc_score_table().await;
    // 5 rows: scores [10, 20, 30, 40, 50].
    let mut ids = Vec::new();
    for s in [10, 20, 30, 40, 50] {
        ids.push(insert_score(&tbl, &mvcc, s, &format!("r{s}")).await.0);
    }
    let pinned = pinned_at(&gate);
    let idx_name = tbl.sorted_indexes().iter_indexes()[0].name_interned;
    let score_id = {
        let interner = tbl.interner().get().await.unwrap();
        interner.touch_ind("score").unwrap().key().id()
    };

    // Pre-condition: the entry gate passes at pin time.
    assert!(
        tbl.sorted_indexes().last_mutation_version(idx_name) <= pinned,
        "pre-condition: gate must pass before the concurrent write"
    );

    // Install the F-58 test seam: park the seek walk AFTER the entry gate
    // has passed (the caller checks `last_mutation_version() <= pinned`
    // before dispatching to `read_as_of_keyset_seek`) but BEFORE the loop's
    // first iteration. This is the exact TOCTOU window.
    let hook = Arc::new(SeekLoopPreIterHook {
        reached: AtomicUsize::new(0),
        resume: tokio::sync::Notify::new(),
        armed: AtomicBool::new(true),
    });
    TEST_SEEK_LOOP_PRE_ITER_HOOK
        .set(Arc::clone(&hook))
        .expect("hook installed once per test process");

    // Spawn the seek read: first page, limit=3 → wants [10, 20, 30] in ASC
    // score order. The read enters `read_as_of_keyset_seek`, passes the
    // entry gate, and parks at the F-58 seam before the loop.
    let tbl_r = tbl.clone();
    let read_handle = tokio::spawn(async move {
        let interner = tbl_r.interner().get().await.unwrap();
        let q = seek_query_asc(interner, i64::MIN, 3, pinned, None);
        let refs = new_map();
        let ctx = FilterContext::new(interner, &refs);
        tbl_r.read(&q, &ctx).await.unwrap()
    });

    // Rendezvous: the read has parked at the F-58 seam. Busy-poll `reached`
    // with `yield_now` so the runtime can poll the spawned read task until
    // it reaches the hook and suspends (same convention as F-48/F-57).
    while hook.reached.load(std::sync::atomic::Ordering::SeqCst) == 0 {
        tokio::task::yield_now().await;
    }

    // While the read is parked, DELETE the score-30 row. This removes its
    // posting from the sorted index AND bumps `last_mutation_version` past
    // the pin. The in-flight seek walk has NOT yet read any postings, so it
    // will walk an index that no longer contains score-30.
    let row30 = find_row_with_score(&mvcc, &ids, 30, pinned, score_id).await;
    tbl.delete(row30).await.unwrap();
    assert!(
        tbl.sorted_indexes().last_mutation_version(idx_name) > pinned,
        "post-delete: high-water must have advanced past the pin"
    );

    // Release the parked read and await its result.
    hook.resume.notify_one();
    let result = read_handle.await.unwrap();

    // POST-FIX: the F-58 post-scan re-check detected the advanced high-water
    // and returned `Ok(None)`, so `read_as_of` fell back to the full scan.
    // The full scan uses tombstone-inclusive enumeration + `get_at(id,
    // pinned)`, which correctly includes the deleted-after-pin row at its
    // pinned value.
    assert_fullscan_path(&result);

    // The correct pinned result is [10, 20, 30]. PRE-FIX (no post-check) the
    // seek would walk the current-state index (now [10, 20, 40, 50], missing
    // score-30's posting) and return [10, 20, 40] — silently missing the row.
    assert_eq!(
        baseline_scores(&result),
        vec![10, 20, 30],
        "post-fix: full-scan fallback must return the deleted-after-pin row \
         at its pinned position (score 30), not the current-state seek result \
         which would miss it"
    );
}

// ─────────────────────────────────────────────────────────────────────────────
// F-67 (#893) — per-index mutation epoch: scope-narrowing proof. Pre-F-67
// `last_mutation_version()` was a SINGLE manager-wide high-water, so mutating
// an UNRELATED sorted index disabled the seek fast path for every cursor on
// the table. Two indexes on ONE table prove: (1) a rank-only UPDATE does not
// disable a `score_idx`-planned cursor; (2) a score UPDATE still does, with
// the full-scan fallback returning the correct pinned-snapshot page.
// ─────────────────────────────────────────────────────────────────────────────

/// Two-index harness: `score_idx` on `score`, `rank_idx` on `rank`, both
/// non-covering. Rows carry `{score, rank, label}`.
async fn make_mvcc_two_index_table() -> (TableManager, Arc<MvccStore>, Arc<RepoTxGate>) {
    let data: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let info: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let history: Arc<dyn Store> = Arc::new(InMemoryStore::new());

    let base = TableManager::create("t".into(), Arc::clone(&data), Arc::clone(&info))
        .await
        .unwrap();

    let gate = Arc::new(RepoTxGate::fresh());
    let mvcc = Arc::new(MvccStore::new(history, Arc::clone(&gate)));
    mvcc.set_retention(Retention::keep_history()).unwrap();

    let tbl = base
        .with_mvcc_store(Arc::clone(&mvcc))
        .with_changefeed(Arc::clone(&gate));
    tbl.create_sorted_index("score_idx", &["score"])
        .await
        .unwrap();
    tbl.create_sorted_index("rank_idx", &["rank"])
        .await
        .unwrap();
    (tbl, mvcc, gate)
}

/// Insert `{score, rank, label}` and return the assigned RecordId.
async fn insert_score_rank(tbl: &TableManager, score: i64, rank: i64, label: &str) -> RecordId {
    let interner = tbl.interner().get().await.unwrap();
    let score_key = interner.touch_ind("score").unwrap().into_key();
    let rank_key = interner.touch_ind("rank").unwrap().into_key();
    let label_key = interner.touch_ind("label").unwrap().into_key();
    tbl.interner().persist().await.unwrap();

    let mut m = new_map();
    m.insert(score_key, InnerValue::Int(score));
    m.insert(rank_key, InnerValue::Int(rank));
    m.insert(label_key, InnerValue::Str(label.to_owned()));
    let rec = InnerValue::Map(m);

    tbl.insert(&rec).await.unwrap()
}

/// Mutating an UNRELATED sorted index (`rank_idx`) does NOT disable the
/// AsOf seek fast path for a cursor planned against `score_idx`; mutating
/// `score_idx` itself still correctly disables it, and the full-scan
/// fallback still returns the correct pinned-snapshot page.
#[tokio::test]
async fn f67_cross_index_mutation_does_not_disable_unrelated_cursor() {
    let (tbl, mvcc, gate) = make_mvcc_two_index_table().await;

    // 10 rows read by the `score_idx` cursor below: score = rank =
    // 0,10,...,90. PLUS one extra "sentinel" row (score = 10_000, rank = 0)
    // that the `score_idx` page query never reaches (its score is far
    // outside the `i64::MIN..` page the test reads) — mutating ONLY the
    // sentinel's `rank` lets us bump `rank_idx`'s epoch without also
    // bumping the SENTINEL RECORD'S OWN MVCC version inside a row the
    // `score_idx` seek's per-candidate classifier (`version_of`) would
    // observe. If the mutated row were IN the read page, the classifier's
    // whole-record `concurrent_modified` check (a pre-existing, orthogonal
    // mechanism — see `read_asof_seek.rs`'s classifier) would trip on ANY
    // field changing, masking the per-index-epoch property this test
    // actually targets.
    let mut ids = Vec::new();
    for i in 0..10i64 {
        let s = i * 10;
        ids.push(insert_score_rank(&tbl, s, s, &format!("r{s}")).await);
    }
    let sentinel_id = insert_score_rank(&tbl, 10_000, 0, "sentinel").await;
    let pinned = pinned_at(&gate);

    let interner = tbl.interner().get().await.unwrap();
    let score_idx_name = interner.touch_ind("score_idx").unwrap().key().id();
    let rank_idx_name = interner.touch_ind("rank_idx").unwrap().key().id();
    let score_field_id = interner.touch_ind("score").unwrap().key().id();
    let rank_field_id = interner.touch_ind("rank").unwrap().key().id();
    let label_field_id = interner.touch_ind("label").unwrap().key().id();
    assert_ne!(
        score_idx_name, rank_idx_name,
        "sanity: the two indexes must have distinct interned names"
    );

    // Pre-condition: both indexes' gates pass at pin time.
    assert!(tbl.sorted_indexes().last_mutation_version(score_idx_name) <= pinned);
    assert!(tbl.sorted_indexes().last_mutation_version(rank_idx_name) <= pinned);

    let refs = new_map();
    let ctx = FilterContext::new(interner, &refs);

    // ── Step 1: mutate `rank_idx` ONLY — update the SENTINEL row's `rank`
    //    field (0 -> 999), leaving `score` untouched. This produces a
    //    RemovePosting+SetPosting pair for `rank_idx` and NOTHING for
    //    `score_idx` (score unchanged -> plan_record_updated's key_changed
    //    == false and there is no covering projection to rewrite). The
    //    sentinel's score (10_000) is outside the `score_idx` page below, so
    //    its bumped MVCC version is never observed by that page's classifier.
    let mut m = new_map();
    m.insert(
        shamir_types::core::interner::InternerKey::new(score_field_id),
        InnerValue::Int(10_000), // score unchanged
    );
    m.insert(
        shamir_types::core::interner::InternerKey::new(rank_field_id),
        InnerValue::Int(999),
    );
    m.insert(
        shamir_types::core::interner::InternerKey::new(label_field_id),
        InnerValue::Str("rank-only-update".to_owned()),
    );
    tbl.set(sentinel_id, &InnerValue::Map(m)).await.unwrap();
    assert!(
        mvcc.version_of(&sentinel_id.to_bytes()) > pinned,
        "sanity: the sentinel row's own MVCC version did advance past the pin \
         (proving this is a REAL concurrent write, not a no-op)"
    );

    // `rank_idx`'s epoch MUST have advanced past the pin...
    assert!(
        tbl.sorted_indexes().last_mutation_version(rank_idx_name) > pinned,
        "rank_idx epoch must advance after a rank-only update"
    );
    // ...but `score_idx`'s epoch MUST NOT — this is the scope-narrowing
    // property F-67 exists for. Under the pre-F-67 manager-wide counter this
    // assertion would FAIL (both indexes shared one counter).
    assert!(
        tbl.sorted_indexes().last_mutation_version(score_idx_name) <= pinned,
        "score_idx epoch must NOT advance from a mutation to the UNRELATED rank_idx index"
    );

    // A cursor planned against `score_idx` (ORDER BY score, page limited to
    // the original 10 rows — well short of the sentinel's score 10_000)
    // must still take the seek fast path — the gate for `score_idx` never
    // tripped, and the sentinel is never a candidate this page's classifier
    // observes.
    let q_score = seek_query_asc_two_idx(interner, i64::MIN, 10, pinned);
    let result_score = tbl.read(&q_score, &ctx).await.unwrap();
    assert_seek_path(&result_score);
    assert_eq!(
        baseline_scores(&result_score),
        (0..10).map(|i| i * 10).collect::<Vec<_>>(),
        "score_idx seek must return all 10 pinned scores unaffected by the rank_idx mutation"
    );

    // ── Step 2: mutate `score_idx` itself — update row 1's `score` field
    //    (10 -> 888). NOW the seek arm for `score_idx` must decline.
    let mut m2 = new_map();
    m2.insert(
        shamir_types::core::interner::InternerKey::new(score_field_id),
        InnerValue::Int(888),
    );
    m2.insert(
        shamir_types::core::interner::InternerKey::new(rank_field_id),
        InnerValue::Int(10), // rank unchanged
    );
    m2.insert(
        shamir_types::core::interner::InternerKey::new(label_field_id),
        InnerValue::Str("score-update".to_owned()),
    );
    tbl.set(ids[1], &InnerValue::Map(m2)).await.unwrap();

    assert!(
        tbl.sorted_indexes().last_mutation_version(score_idx_name) > pinned,
        "score_idx epoch must advance after a score-changing update to score_idx itself"
    );

    // The seek arm for `score_idx` must now DECLINE, falling back to the
    // full scan — which still returns the CORRECT pinned-snapshot page
    // (row 1 at its OLD score, 10, not the post-pin 888).
    let result_score_after = tbl.read(&q_score, &ctx).await.unwrap();
    assert_fullscan_path(&result_score_after);
    assert_eq!(
        baseline_scores(&result_score_after),
        (0..10).map(|i| i * 10).collect::<Vec<_>>(),
        "full-scan fallback must return every row at its PINNED score, \
         including row 1 at its old score (10), not the post-pin 888"
    );
}

/// Build a seek AsOf query (ASC) against `score` for the two-index harness —
/// mirrors `seek_query_asc` but is kept separate since it's only used by the
/// F-67 cross-index test (the two-index harness is otherwise independent of
/// the single-index harness's helpers).
fn seek_query_asc_two_idx(interner: &Interner, seek: i64, limit: u64, pinned: u64) -> ReadQuery {
    let mut q = ReadQuery::new("t")
        .select(Select::fields([field_target(interner, "score")]))
        .order_by(OrderBy::asc(field_target(interner, "score")))
        .pagination(Pagination::after_with_id(
            vec![DVal::Int(seek)],
            Some(limit),
            None,
        ));
    q.temporal = Temporal::AsOf {
        at: At::Version(pinned),
    };
    q
}

/// A rebuilt index proves nothing about rows older than the rebuild, and the
/// as-of gate moves with it.
#[tokio::test]
async fn repair_does_not_prove_rows_of_older_versions() {
    let (tbl, mvcc, gate) = make_mvcc_score_table().await;
    let older = pinned_at(&gate);
    let _ = insert_score(&tbl, &mvcc, 1, "a").await;
    let name = tbl.sorted_indexes().iter_indexes()[0].name_interned;
    let pinned = pinned_at(&gate);

    tbl.repair().await.unwrap();

    let indexes = tbl.sorted_indexes();
    assert!(indexes.holds_every_row(name));
    assert!(!indexes.holds_every_row_since(name, older));
    assert!(indexes.holds_every_row_since(name, pinned));
    assert!(indexes.last_mutation_version(name) >= pinned);
}

/// BOTH extremes of `score` in ONE pinned query: two `SelectItem::Aggregate`
/// items (`AggFunc::Min` at slot 0, `AggFunc::Max` at slot 1) folded by the
/// single `AggregateScan` scan path — NOT an ORDER BY + LIMIT 1 seek, which
/// returns the first row instead of folding extremes.
async fn pinned_extremes(tbl: &TableManager, pinned: u64) -> DbResult<QueryResult> {
    let interner = tbl.interner().get().await.unwrap();
    let field = AggregateField::Field(id_path(interner, "score"));
    let items = [AggFunc::Min, AggFunc::Max]
        .into_iter()
        .enumerate()
        .map(|(slot, func)| SelectItem::Aggregate {
            func,
            field: field.clone(),
            input: None,
            alias: OutputSlot(slot as u64),
            distinct: false,
        })
        .collect();
    let mut q = ReadQuery::new("t");
    q.select = Select {
        items,
        distinct: false,
    };
    q.temporal = Temporal::AsOf {
        at: At::Version(pinned),
    };
    let refs = new_map();
    let ctx = FilterContext::new(interner, &refs);
    tbl.read(&q, &ctx).await
}

/// #2610 — VACUUM OVERLAP: ONE pinned `AS OF` query folding BOTH extremes
/// (`AggFunc::Min` + `AggFunc::Max` on sorted-indexed `score`) parks at the
/// post-pin seam while the test runs an EXPLICIT `vacuum_superseded` on a row
/// replaced once before the pin and once after it. The vacuum drops the
/// version replaced before the pin and keeps the one the pin still reads, so
/// the floor rises to the first replacement and `AS OF` version 1 refuses
/// `AsOfBelowHistoryFloor`. Temporal aggregates always take the
/// `AggregateScan` full scan, never the seek arm; the ordered read of the same
/// pin is checked for its rows.
#[tokio::test]
async fn asof_read_overlapped_with_explicit_vacuum() {
    let (tbl, mvcc, gate) = make_mvcc_score_table().await;
    let row10 = insert_score(&tbl, &mvcc, 5, "r10").await.0;
    let (score_id, label_id) = {
        let i = tbl.interner().get().await.unwrap();
        (
            i.touch_ind("score").unwrap().key().id(),
            i.touch_ind("label").unwrap().key().id(),
        )
    };
    let record = |score: i64, label: &str| {
        let mut m = new_map();
        m.insert(
            shamir_types::core::interner::InternerKey::new(score_id),
            InnerValue::Int(score),
        );
        m.insert(
            shamir_types::core::interner::InternerKey::new(label_id),
            InnerValue::Str(label.to_owned()),
        );
        InnerValue::Map(m)
    };
    tbl.set(row10, &record(10, "r10-replaced")).await.unwrap();
    let replaced_by = mvcc.version_of(&row10.to_bytes());
    let _ = insert_score(&tbl, &mvcc, 30, "r30").await;
    let pinned = pinned_at(&gate);
    assert!(replaced_by < pinned, "replacement must precede the pin");
    // A replacement AFTER the pin: the version the pinned query needs is now
    // superseded, and only the pin keeps it from the vacuum.
    tbl.set(row10, &record(99, "r10-after-pin")).await.unwrap();
    let hook = Arc::new(SeekLoopPreIterHook {
        reached: AtomicUsize::new(0),
        resume: tokio::sync::Notify::new(),
        armed: AtomicBool::new(true),
    });
    TEST_SEEK_LOOP_PRE_ITER_HOOK
        .set(Arc::clone(&hook))
        .expect("hook once per process");
    let tbl_r = tbl.clone();
    let read = tokio::spawn(async move { pinned_extremes(&tbl_r, pinned).await });
    while hook.reached.load(std::sync::atomic::Ordering::SeqCst) == 0 {
        tokio::task::yield_now().await;
    }
    // Parked AFTER the pin: current-only, EXPLICITLY vacuum the superseded versions.
    mvcc.set_retention(Retention::current_only()).unwrap();
    let removed = mvcc
        .vacuum_superseded(RecordKey::from_slice(&row10.to_bytes()))
        .await
        .unwrap();
    assert!(removed >= 1, "the version replaced before the pin must go");
    hook.resume.notify_one();
    // BOTH slots of the SAME pinned read survive: (MIN, MAX).
    let result = read.await.unwrap().unwrap();
    let [QueryRecord::Projection(values, _)] = result.records.as_slice() else {
        panic!("expected one projection record, got {:?}", result.records);
    };
    assert_eq!(values.get(&OutputSlot(0)), Some(&DVal::Int(10)));
    assert_eq!(values.get(&OutputSlot(1)), Some(&DVal::Int(30)));
    let interner = tbl.interner().get().await.unwrap();
    let refs = new_map();
    let ctx = FilterContext::new(interner, &refs);
    // The ordered read of the same pin. The write after the pin changed the
    // sorted index, so it is answered without the seek shortcut.
    let ordered = tbl
        .read(&seek_query_asc(interner, i64::MIN, 1, pinned, None), &ctx)
        .await
        .unwrap();
    assert_eq!(baseline_scores(&ordered), [10]);
    assert_eq!(
        mvcc.history_floor().await.unwrap(),
        replaced_by,
        "floor == the replacement version (no vacuum after the reads)"
    );
    let mut q = ReadQuery::new("t")
        .select(Select::fields([field_target(interner, "score")]))
        .order_by(OrderBy::asc(field_target(interner, "score")));
    q.temporal = Temporal::AsOf { at: At::Version(1) };
    let err = tbl.read(&q, &ctx).await.unwrap_err();
    assert!(matches!(err, DbError::AsOfBelowHistoryFloor { .. }));
}
