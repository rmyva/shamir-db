//! Cursor pages 1/10/100 deep — keyset (`Pagination::After`) walk-cost
//! benchmark. F-53d (#877): this workload category (cursor pagination
//! depth) had no dedicated bench before this file — `keyset_seek.rs`
//! measures a single page's cost as table size N grows, and
//! `shamir-db/benches/changelog_read.rs` measures changelog backfill depth,
//! but neither walks a chain of consecutive keyset pages the way a client
//! actually pages through a cursor (`FetchNext` × depth).
//!
//! Measures the cost of walking `depth` consecutive keyset pages
//! (`ORDER BY y ASC AFTER [seek] LIMIT k`, `k` = 50), each page's seek key
//! derived from the previous page's last row — the same "wire" sequence a
//! `cursor_handlers.rs` `FetchNext` loop drives, minus the batch/session
//! layer. Table is fixed at 50,000 rows with a sorted index on `y` so pages
//! deep into the range (100 pages × 50 rows = 5,000 rows in) still land well
//! inside the fixture.
//!
//! Three cells, one per requested depth:
//!   * `pages_deep/1`   — a single page (first-page cost only).
//!   * `pages_deep/10`  — 10 consecutive pages walked from the start.
//!   * `pages_deep/100` — 100 consecutive pages walked from the start.
//!
//! Preflight (e6 #4): before timing, EXPLAIN the page query (planner-only
//! dry run) and require the `KeysetSeek` plan over a sorted index (`EXPLAIN`
//! reports `sorted_idx_{name_interned}` numerically — see
//! `read/dispatch/explain.rs`); walk the full deepest sequence once with
//! every row's `y` checked.
//!
//! Because each page's seek key depends on the previous page's result, the
//! whole `depth`-page walk is one indivisible unit of work per iteration —
//! there is no shared-fixture split point inside a single cell the way
//! `keyset_seek.rs` splits "build once, read many". The table fixture
//! itself IS shared read-only across iterations (`bench_async`, plan 1):
//! walking a keyset cursor never mutates the table.
//!
//! Uses the fixed-iteration harness (`bench_scale_tool`), never Criterion.
//!
//! Run:
//!   cargo bench -p shamir-engine --bench cursor_pages_depth

use std::rc::Rc;
use std::sync::Arc;

use bench_scale_tool::Harness;
use shamir_engine::query::filter::eval_context::FilterContext;
use shamir_engine::table::table_manager::TableManager;
use shamir_query_builder::dict::{FieldResolver, LocalFieldDictionary};
use shamir_query_builder::query::Query;
use shamir_query_types::read::{FieldId, PlanType};
use shamir_query_types::write::DVal;
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::Store;
use shamir_types::core::interner::TouchInd;
use shamir_types::types::common::{new_map, new_map_wc};
use shamir_types::types::value::InnerValue;

/// Table size. Large enough that a 100-page-deep walk (100 * PAGE_SIZE =
/// 5,000 rows) stays comfortably inside the fixture with headroom to spare.
const TABLE_ROWS: usize = 50_000;

/// Rows per page — a realistic client page size.
const PAGE_SIZE: u64 = 50;

/// Cursor depths under test — the three named cells from the F-53d brief.
const DEPTHS: &[usize] = &[1, 10, 100];

fn rt() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

/// Build a table of `n` records `{ y: i }` for `i in 0..n` (unique, dense
/// `y`) with a sorted index on `y` — same fixture shape as `keyset_seek.rs`.
async fn build_table(n: usize) -> TableManager {
    let data: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let info: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let mgr = TableManager::create("bench_table".into(), data, info)
        .await
        .unwrap();

    let interner = mgr.interner_for_test().get().await.unwrap();
    let k_y = match interner.touch_ind("y").unwrap() {
        TouchInd::Exists(k) | TouchInd::New(k) => k,
    };

    let chunk = 10_000;
    let mut batch = Vec::with_capacity(chunk);
    for i in 0..n {
        let mut m = new_map_wc(1);
        m.insert(k_y.clone(), InnerValue::Int(i as i64));
        batch.push(InnerValue::Map(m));
        if batch.len() == chunk || i == n - 1 {
            mgr.insert_many(&batch).await.unwrap();
            batch.clear();
        }
    }

    mgr.create_sorted_index("y_sorted", &["y"]).await.unwrap();
    mgr
}

/// Dictionary scope lowered from the fixture interner — the builder refuses
/// textual field spellings (`y`) without a published `FieldId` to resolve to.
async fn dict_scope(table: &TableManager) -> Rc<dyn FieldResolver> {
    let interner = table.interner_for_test().get().await.unwrap();
    let key = match interner.touch_ind("y").unwrap() {
        TouchInd::Exists(k) | TouchInd::New(k) => k,
    };
    let mut dict = LocalFieldDictionary::new();
    dict.touch("y", FieldId::new(key.id()).unwrap()).unwrap();
    Rc::new(dict)
}

/// Walk `depth` consecutive keyset pages from the start of the `y` range,
/// deriving each seek key from the previous page's last row. Returns the
/// total rows seen.
///
/// Completeness gate (e6 #2720): with dense unique `y`, page `p` MUST
/// return exactly `PAGE_SIZE` rows ending at `y = (p+1) * PAGE_SIZE - 1`.
/// With `check_every_y`, every row's `y` must equal `p * PAGE_SIZE + j` —
/// the preflight uses this to prove a full non-repeating sequence. Any
/// violation aborts the bench instead of timing a truncated walk.
async fn walk_pages(mgr: &TableManager, depth: usize, check_every_y: bool) -> usize {
    // Start below the smallest `y` (0) so the first page's seek is
    // exclusive-start and picks up row 0.
    let mut seek = DVal::Int(-1);
    let mut total_rows = 0usize;

    let scope = dict_scope(mgr).await;

    for p in 0..depth {
        let q = Query::from("bench_table")
            .with_scope(Rc::clone(&scope))
            .order_by_asc("y")
            .after(vec![seek.clone()], Some(PAGE_SIZE))
            .build()
            .unwrap();

        let interner = mgr.interner_for_test().get().await.unwrap();
        let refs = new_map();
        let ctx = FilterContext::new(interner, &refs);
        let result = mgr.read(&q, &ctx).await.unwrap();

        total_rows += result.records.len();

        // Completeness gate: a short page must fail the bench.
        assert_eq!(
            result.records.len() as u64,
            PAGE_SIZE,
            "page {p} of depth-{depth} walk returned {} rows, expected {PAGE_SIZE}",
            result.records.len()
        );

        if check_every_y {
            // Preflight-only pin: every page must take the sorted-index keyset path.
            let used = result
                .stats
                .as_ref()
                .expect("keyset page stats")
                .index_used
                .as_deref()
                .expect("keyset page index_used");
            assert!(
                used.starts_with("sorted_idx_") && used.ends_with("_keyset"),
                "page {p} of depth-{depth} walk must take the sorted-index keyset path, got `{used}`"
            );
            for (j, r) in result.records.iter().enumerate() {
                let y = r
                    .get_value_i64("y")
                    .unwrap_or_else(|| panic!("page {p} row {j}: no `y`"));
                let expected_y = (p as u64 * PAGE_SIZE + j as u64) as i64;
                assert_eq!(
                    y, expected_y,
                    "page {p} row {j}: y={y}, expected {expected_y}"
                );
            }
        }

        // Advance the seek to the last row's `y` value for the next page.
        // `get_value_i64` reads through either `QueryRecord` variant the
        // read path may return (`Direct` for a plain projection, `Inserted`
        // when the planner's fast keyset-seek path attaches the record via
        // the write-result shape).
        let last_y = result
            .records
            .last()
            .and_then(|r| r.get_value_i64("y"))
            .unwrap_or_else(|| panic!("page {p} of depth-{depth} walk: last record has no `y`"));
        let expected_last_y = ((p as u64 + 1) * PAGE_SIZE - 1) as i64;
        assert_eq!(
            last_y, expected_last_y,
            "page {p} of depth-{depth} walk ended at y={last_y}, expected {expected_last_y}"
        );
        seek = DVal::Int(last_y);
    }

    total_rows
}

/// Index-plan gate (e6 #2720): EXPLAIN the first keyset page (planner-only
/// dry run) and require `PlanType::KeysetSeek` via a sorted index. EXPLAIN
/// reports `sorted_idx_{name_interned}` (numeric interner id), not the
/// textual index name — the fixture has exactly one index, so the prefix
/// plus KeysetSeek pins the indexed read.
async fn assert_index_plan(mgr: &TableManager) {
    let scope = dict_scope(mgr).await;
    let q = Query::from("bench_table")
        .with_scope(Rc::clone(&scope))
        .order_by_asc("y")
        .after(vec![DVal::Int(-1)], Some(PAGE_SIZE))
        .explain()
        .build()
        .unwrap();

    let interner = mgr.interner_for_test().get().await.unwrap();
    let refs = new_map();
    let ctx = FilterContext::new(interner, &refs);
    let result = mgr.read(&q, &ctx).await.unwrap();

    let plan = result
        .explain
        .as_ref()
        .expect("EXPLAIN read must return a plan");
    assert_eq!(
        plan.plan_type,
        PlanType::KeysetSeek,
        "keyset page query is not planned as KeysetSeek (plan: {:?})",
        plan.plan_type
    );
    assert!(
        plan.index_used
            .as_deref()
            .is_some_and(|idx| idx.starts_with("sorted_idx_")),
        "keyset page query does not use a sorted index (used: {:?})",
        plan.index_used
    );
}

fn main() {
    let mut h = Harness::new("cursor_pages_depth", env!("CARGO_MANIFEST_DIR"));
    let rt = rt();

    let mgr = rt.block_on(build_table(TABLE_ROWS));

    // ── Preflight (e6 #2720) ─────────────────────────────────────────
    // Index plan + full deepest walk with every row's y verified.
    rt.block_on(assert_index_plan(&mgr));
    {
        let deepest = *DEPTHS.iter().max().expect("DEPTHS is nonempty");
        let mgr = mgr.clone();
        let total = rt.block_on(async move { walk_pages(&mgr, deepest, true).await });
        assert_eq!(
            total as u64,
            deepest as u64 * PAGE_SIZE,
            "preflight deepest walk ({deepest} pages) delivered {total} rows, \
             expected {deepest} * {PAGE_SIZE}"
        );
    }

    for &depth in DEPTHS {
        let mgr = mgr.clone();
        h.bench_async(&format!("pages_deep/{depth}"), move || {
            let mgr = mgr.clone();
            async move {
                std::hint::black_box(walk_pages(&mgr, depth, false).await);
            }
        });
    }

    h.run();
}
