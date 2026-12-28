//! ORDER BY pipeline benchmark (fixed-iteration harness).
//!
//! The gate cell `order_by_indexed_field_limit_100/score_asc_limit_100` is a
//! REAL indexed read: identical shuffled data in two tables, one with a
//! sorted index on `score`, one without; plan and exact first-100 scores are
//! asserted before timing (#2718). The old in-memory sort microtest is kept
//! under its accurate name `order_by_sort_microtest/presorted_score_asc_limit_100`.
//! Fixture N is 2_000 (was 100_000) to fit the per-call budget; relative
//! phase breakdown is unchanged.

use std::hint::black_box;
use std::rc::Rc;
use std::sync::Arc;

use bench_scale_tool::Harness;
use shamir_engine::query::filter::eval_context::FilterContext;
use shamir_engine::query::read::exec::{apply_order_by_qv, apply_pagination, apply_select_value};
use shamir_engine::query::read::{
    OrderBy, OrderByItem, OrderDirection, Pagination, PlanType, ReadQuery, Select, SelectItem,
};
use shamir_engine::table::table_manager::TableManager;
use shamir_funclib::scalar_resolver::ScalarResolver;
use shamir_query_builder::dict::{FieldResolver, LocalFieldDictionary};
use shamir_query_builder::query::Query;
use shamir_query_types::read::{FieldId, FieldTarget, IdPath, QueryRecord};
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::Store;
use shamir_types::core::interner::{Interner, InternerKey, TouchInd};
use shamir_types::types::common::{new_map, new_map_wc};
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::{InnerValue, QueryValue};

fn touch(interner: &Interner, s: &str) -> InternerKey {
    match interner.touch_ind(s).unwrap() {
        TouchInd::Exists(k) | TouchInd::New(k) => k,
    }
}

fn fid(interner: &Interner, name: &str) -> FieldId {
    FieldId::new(interner.touch_ind(name).unwrap().into_key().id())
        .expect("interner ids are nonzero")
}

fn field(interner: &Interner, name: &str) -> FieldTarget {
    FieldTarget::Source(IdPath::new(vec![fid(interner, name)]).expect("paths are nonempty"))
}

/// Build one record: `{ id, name, email, score, active, created_at }`.
fn make_record(interner: &Interner, idx: u32) -> InnerValue {
    let mut m = new_map_wc(8);
    m.insert(touch(interner, "id"), InnerValue::Int(idx as i64));
    m.insert(
        touch(interner, "name"),
        InnerValue::Str(format!("user-{idx}")),
    );
    m.insert(
        touch(interner, "email"),
        InnerValue::Str(format!("user{idx}@example.com")),
    );
    m.insert(
        touch(interner, "score"),
        InnerValue::F64((idx as f64) * 1.7),
    );
    m.insert(
        touch(interner, "active"),
        InnerValue::Bool(idx.is_multiple_of(2)),
    );
    m.insert(
        touch(interner, "created_at"),
        InnerValue::Int(1_700_000_000 + idx as i64),
    );
    InnerValue::Map(m)
}

fn rt() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

/// Build a real table of `n` records `{ score: f64 }` in SHUFFLED order
/// (`(i * 7919) % n` is a bijection over `n`), so stored order differs from
/// the requested ASC order.
async fn build_score_table(n: usize) -> TableManager {
    let data: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let info: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let mgr = TableManager::create("bench_table".into(), data, info)
        .await
        .unwrap();

    let interner = mgr.interner_for_test().get().await.unwrap();
    let k_score = match interner.touch_ind("score").unwrap() {
        TouchInd::Exists(k) | TouchInd::New(k) => k,
    };

    let chunk = 10_000;
    let mut batch = Vec::with_capacity(chunk);
    for i in 0..n {
        let mut m = new_map_wc(1);
        let score = ((i as u64 * 7919) % n as u64) as f64 * 1.7;
        m.insert(k_score.clone(), InnerValue::F64(score));
        batch.push(InnerValue::Map(m));
        if batch.len() == chunk || i == n - 1 {
            mgr.insert_many(&batch).await.unwrap();
            batch.clear();
        }
    }
    mgr
}

/// Scope resolving the `score` spelling against the fixture interner
/// (FK1: the pure builder refuses unresolved field names).
async fn score_scope(mgr: &TableManager) -> Rc<dyn FieldResolver> {
    let interner = mgr.interner_for_test().get().await.unwrap();
    let mut dict = LocalFieldDictionary::new();
    let key = match interner.touch_ind("score").unwrap() {
        TouchInd::Exists(k) | TouchInd::New(k) => k,
    };
    dict.touch("score", FieldId::new(key.id()).unwrap())
        .unwrap();
    Rc::new(dict)
}

/// ORDER BY score ASC LIMIT 100 — the identical query for both tables.
fn score_limit_query(scope: &Rc<dyn FieldResolver>) -> ReadQuery {
    Query::from("bench_table")
        .with_scope(Rc::clone(scope))
        .order_by_asc("score")
        .limit(100)
        .unwrap_build()
}

/// #2718 pre-timing assertions: the indexed table must plan the sorted-index
/// fast path, the identical table WITHOUT the index must plan a full scan,
/// and both paths must return the exact expected first-100 scores. Scores
/// are distinct multiples of 1.7 (each exactly once), so ascending row `k`
/// must carry `k as f64 * 1.7` (no record equality — value parity only).
async fn assert_index_control(mgr_sorted: &TableManager, mgr_plain: &TableManager) {
    let scope = score_scope(mgr_sorted).await;
    let q = score_limit_query(&scope);
    let mut explain_q = q.clone();
    explain_q.explain = true;

    for (mgr, want_index) in [(mgr_sorted, true), (mgr_plain, false)] {
        let interner = mgr.interner_for_test().get().await.unwrap();
        let refs = new_map();
        let ctx = FilterContext::new(interner, &refs);
        let plan = mgr
            .read(&explain_q, &ctx)
            .await
            .unwrap()
            .explain
            .expect("explain plan present");
        if want_index {
            assert!(
                matches!(
                    plan.plan_type,
                    PlanType::OrderLimitFast | PlanType::SortedIndexScan
                ),
                "indexed table must use the index path, got {:?}",
                plan.plan_type
            );
            assert!(
                plan.index_used
                    .as_deref()
                    .is_some_and(|i| i.contains("sorted_idx")),
                "indexed table must name the sorted index, got {:?}",
                plan.index_used
            );
        } else {
            assert!(
                matches!(plan.plan_type, PlanType::FullScan),
                "plain table must full-scan, got {:?}",
                plan.plan_type
            );
            assert!(
                plan.index_used.is_none(),
                "plain table must not use an index, got {:?}",
                plan.index_used
            );
        }
    }

    let read_result = async |mgr: &TableManager| {
        let interner = mgr.interner_for_test().get().await.unwrap();
        let refs = new_map();
        let ctx = FilterContext::new(interner, &refs);
        mgr.read(&q, &ctx).await.unwrap()
    };
    let sorted_res = read_result(mgr_sorted).await;
    let plain_res = read_result(mgr_plain).await;
    // Actual reads: indexed stats must name the sorted-index first-K path, plain stats None.
    let sorted_used = sorted_res
        .stats
        .as_ref()
        .expect("indexed read stats")
        .index_used
        .as_deref();
    assert!(
        sorted_used.is_some_and(|i| i.starts_with("sorted_idx_") && i.ends_with("_first_k")),
        "indexed read stats must report sorted_idx_.._first_k, got {sorted_used:?}"
    );
    let plain_used = plain_res
        .stats
        .as_ref()
        .expect("plain read stats")
        .index_used
        .as_deref();
    assert!(
        plain_used.is_none(),
        "plain-table read stats must not report an index, got {plain_used:?}"
    );
    let sorted_rows = sorted_res.records;
    let plain_rows = plain_res.records;
    assert_eq!(sorted_rows.len(), 100, "indexed read must return 100 rows");
    assert_eq!(plain_rows.len(), 100, "plain read must return 100 rows");
    for (k, (a, b)) in sorted_rows.iter().zip(&plain_rows).enumerate() {
        let want = k as f64 * 1.7;
        let got = |rec: &QueryRecord| match rec.get_value_owned("score") {
            Some(QueryValue::F64(s)) => s,
            other => panic!("row {k}: expected F64 score, got {other:?}"),
        };
        assert_eq!(got(a), want, "indexed path row {k}: wrong score");
        assert_eq!(got(b), want, "plain path row {k}: wrong score");
    }
}

fn main() {
    let mut h = Harness::new("order_by_pipeline", env!("CARGO_MANIFEST_DIR"));

    // ── Setup ─────────────────────────────────────────────────────
    // Leaked so the bench closures can borrow it for `'static`
    // (same pattern as `select_pipeline.rs`).
    let interner: &'static Interner = Box::leak(Box::new(Interner::new()));
    for k in ["id", "name", "email", "score", "active", "created_at"] {
        let _ = interner.touch_ind(k);
    }
    // ORDER BY targets source fields, not projected output slots: the
    // output-slot key map stays empty. Each bench below gets its own
    // closure-owned clone — the `move` bench closures must not move the
    // shared (non-`Copy`) map out from under the later scenarios.
    let slot_keys = new_map();

    // Fixture N is 2_000 (was 100_000): fits the per-call budget of the
    // fixed-iteration harness; each iteration also clones the O(N) fixture.
    let n_records: u64 = 2_000;
    let raw_records: Vec<(RecordId, InnerValue)> = (0..n_records)
        .map(|i| (RecordId::new(), make_record(interner, i as u32)))
        .collect();

    let select_all = Select {
        items: vec![SelectItem::All],
        distinct: false,
    };

    // Project once — ORDER BY operates on `Vec<QueryValue>`.
    let projected: Vec<QueryValue> = apply_select_value(
        &raw_records,
        &select_all,
        interner,
        ScalarResolver::builtins_only(),
    )
    .unwrap();

    let order_by_score = OrderBy {
        items: vec![OrderByItem {
            field: field(interner, "score"),
            direction: OrderDirection::Asc,
            nulls: None,
        }],
    };

    let order_by_email = OrderBy {
        items: vec![OrderByItem {
            field: field(interner, "email"),
            direction: OrderDirection::Asc,
            nulls: None,
        }],
    };

    // ── Scenario 1: in-memory sort microtest (accurately renamed) ─
    // Sorts the pre-sorted projection (no table, no index, no planner).
    // The perf-gate cell `order_by_indexed_field_limit_100` is now the real
    // indexed read below; this is the historical sort baseline.
    {
        let projected = projected.clone();
        let order_by_score = order_by_score.clone();
        let slot_keys = slot_keys.clone();
        h.bench_batched(
            "order_by_sort_microtest/presorted_score_asc_limit_100",
            move || projected.clone(),
            move |mut recs| {
                apply_order_by_qv(&mut recs, &order_by_score, interner, &slot_keys);
                let limited = apply_pagination(
                    recs,
                    &Pagination::LimitOffset {
                        limit: Some(100),
                        offset: 0,
                    },
                    false,
                );
                black_box(limited);
            },
        );
    }

    // ── Scenario 2: non-indexed field + LIMIT 100 ─────────────────
    {
        let projected = projected.clone();
        let order_by_email = order_by_email.clone();
        let slot_keys = slot_keys.clone();
        h.bench_batched(
            "order_by_non_indexed_field_limit_100/email_asc_limit_100",
            move || projected.clone(),
            move |mut recs| {
                apply_order_by_qv(&mut recs, &order_by_email, interner, &slot_keys);
                let limited = apply_pagination(
                    recs,
                    &Pagination::LimitOffset {
                        limit: Some(100),
                        offset: 0,
                    },
                    false,
                );
                black_box(limited);
            },
        );
    }

    // ── Scenario 3: non-indexed field, full sort (no LIMIT) ───────
    {
        let projected = projected.clone();
        let order_by_email = order_by_email.clone();
        let slot_keys = slot_keys.clone();
        h.bench_batched(
            "order_by_non_indexed_field_full/email_asc_full",
            move || projected.clone(),
            move |mut recs| {
                apply_order_by_qv(&mut recs, &order_by_email, interner, &slot_keys);
                black_box(recs);
            },
        );
    }

    // ══════════════════════════════════════════════════════════════
    // #2718: the gate cell `order_by_indexed_field_limit_100` times the
    // REAL indexed read; the identical plain table is the control. Plans
    // and exact first-100 scores are asserted before timing.
    // ══════════════════════════════════════════════════════════════
    let rt = rt();
    let n_index_control: usize = 2_000;
    {
        let mgr_sorted = rt.block_on(async {
            let mgr = build_score_table(n_index_control).await;
            mgr.create_sorted_index("score_sorted", &["score"])
                .await
                .unwrap();
            mgr
        });
        let mgr_plain = rt.block_on(build_score_table(n_index_control));
        rt.block_on(assert_index_control(&mgr_sorted, &mgr_plain));

        let scope = rt.block_on(score_scope(&mgr_sorted));
        let q = score_limit_query(&scope);
        h.bench_async(
            "order_by_indexed_field_limit_100/score_asc_limit_100",
            move || {
                let mgr = mgr_sorted.clone();
                let q = q.clone();
                async move {
                    let interner = mgr.interner_for_test().get().await.unwrap();
                    let refs = new_map();
                    let ctx = FilterContext::new(interner, &refs);
                    black_box(mgr.read(&q, &ctx).await.unwrap());
                }
            },
        );

        let scope = rt.block_on(score_scope(&mgr_plain));
        let q = score_limit_query(&scope);
        h.bench_async("order_by_index_control/plain_score_limit_100", move || {
            let mgr = mgr_plain.clone();
            let q = q.clone();
            async move {
                let interner = mgr.interner_for_test().get().await.unwrap();
                let refs = new_map();
                let ctx = FilterContext::new(interner, &refs);
                black_box(mgr.read(&q, &ctx).await.unwrap());
            }
        });
    }

    // ══════════════════════════════════════════════════════════════
    // Single-column type-specialised scenarios (for #109)
    // ══════════════════════════════════════════════════════════════

    let order_by_id = OrderBy {
        items: vec![OrderByItem {
            field: field(interner, "id"),
            direction: OrderDirection::Asc,
            nulls: None,
        }],
    };
    let order_by_active = OrderBy {
        items: vec![OrderByItem {
            field: field(interner, "active"),
            direction: OrderDirection::Asc,
            nulls: None,
        }],
    };
    let order_by_multi = OrderBy {
        items: vec![
            OrderByItem {
                field: field(interner, "active"),
                direction: OrderDirection::Asc,
                nulls: None,
            },
            OrderByItem {
                field: field(interner, "email"),
                direction: OrderDirection::Asc,
                nulls: None,
            },
        ],
    };

    {
        let projected = projected.clone();
        let order_by_id = order_by_id.clone();
        let slot_keys = slot_keys.clone();
        h.bench_batched(
            "order_by_single_column_typed/id_i64_asc_full",
            move || projected.clone(),
            move |mut recs| {
                apply_order_by_qv(&mut recs, &order_by_id, interner, &slot_keys);
                black_box(recs);
            },
        );
    }
    {
        let projected = projected.clone();
        let order_by_score = order_by_score.clone();
        let slot_keys = slot_keys.clone();
        h.bench_batched(
            "order_by_single_column_typed/score_f64_asc_full",
            move || projected.clone(),
            move |mut recs| {
                apply_order_by_qv(&mut recs, &order_by_score, interner, &slot_keys);
                black_box(recs);
            },
        );
    }
    {
        let projected = projected.clone();
        let order_by_email = order_by_email.clone();
        let slot_keys = slot_keys.clone();
        h.bench_batched(
            "order_by_single_column_typed/email_str_asc_full",
            move || projected.clone(),
            move |mut recs| {
                apply_order_by_qv(&mut recs, &order_by_email, interner, &slot_keys);
                black_box(recs);
            },
        );
    }
    {
        let projected = projected.clone();
        let order_by_active = order_by_active.clone();
        let slot_keys = slot_keys.clone();
        h.bench_batched(
            "order_by_single_column_typed/active_bool_asc_full",
            move || projected.clone(),
            move |mut recs| {
                apply_order_by_qv(&mut recs, &order_by_active, interner, &slot_keys);
                black_box(recs);
            },
        );
    }

    // ── Multi-column / fallback path (must not regress) ───────────
    {
        let projected = projected.clone();
        let slot_keys = slot_keys.clone();
        h.bench_batched(
            "order_by_multi_column/active_then_email_asc_full",
            move || projected.clone(),
            move |mut recs| {
                apply_order_by_qv(&mut recs, &order_by_multi, interner, &slot_keys);
                black_box(recs);
            },
        );
    }

    h.run();
}
