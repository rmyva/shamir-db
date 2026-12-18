//! SELECT projection bench — no GROUP BY, no aggregates.
//!
//! `SelectProjection::project_value` is called once per record on every read
//! query. Hot loop allocates:
//!   - `resolve_field` clones the leaf (already optimised on the
//!     filter side via `resolve_field_ref` — projection still uses
//!     the owned variant);
//!   - `inner_value_to_query_value` walks the leaf into QueryValue;
//!   - `key.to_string()` allocates the output map key per field
//!     per record (alias or last path segment).
//!
//! Bench drives `apply_select_value` over 1000 records, 5 selected fields.
//!
//! Note: J1 migration — apply_select (legacy value path) removed; bench now uses
//! apply_select_value (QueryValue path) + apply_order_by_qv.
//!
//! Migrated to the fixed-iteration harness (`bench_scale_tool`): sync
//! fixtures (interner, records, select/order-by/pagination shapes) built
//! ONCE outside the timed closures (plan 1). The end-to-end push-down
//! comparison (`bench_pushdown`) builds a fresh `TableManager` per N
//! outside the timed loop too and drives async reads through
//! `bench_async` (harness-owned shared runtime).

use std::hint::black_box;
use std::sync::Arc;

use bench_scale_tool::Harness;
use shamir_engine::query::filter::eval_context::FilterContext;
use shamir_engine::query::read::exec::{apply_order_by_qv, apply_pagination, apply_select_value};
use shamir_engine::query::read::{
    OrderBy, OrderByItem, OrderDirection, Pagination, ReadQuery, Select, SelectItem,
};
use shamir_engine::repo::{BoxRepo, RepoInstance};
use shamir_funclib::scalar_resolver::ScalarResolver;
use shamir_query_types::filter::{Filter, FilterValue};
use shamir_query_types::read::{FieldId, FieldTarget, IdPath, OutputSlot, Temporal};
use shamir_query_types::TableRef;
use shamir_storage::storage_in_memory::InMemoryRepo;
use shamir_types::core::interner::{Interner, TouchInd};
use shamir_types::types::common::{new_map, new_map_wc};
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::{InnerValue, QueryValue};

fn fid(interner: &Interner, name: &str) -> FieldId {
    FieldId::new(interner.touch_ind(name).unwrap().into_key().id())
        .expect("interner ids are nonzero")
}

fn field(interner: &Interner, name: &str) -> FieldTarget {
    FieldTarget::Source(IdPath::new(vec![fid(interner, name)]).expect("paths are nonempty"))
}

fn make_record(interner: &Interner, idx: u32) -> InnerValue {
    let touch = |s: &str| match interner.touch_ind(s).unwrap() {
        TouchInd::Exists(k) | TouchInd::New(k) => k,
    };
    let mut m = new_map_wc(10);
    m.insert(touch("id"), InnerValue::Int(idx as i64));
    m.insert(touch("name"), InnerValue::Str(format!("user-{}", idx)));
    m.insert(touch("age"), InnerValue::Int((idx % 100) as i64));
    m.insert(touch("score"), InnerValue::F64(idx as f64 * 1.5));
    m.insert(
        touch("email"),
        InnerValue::Str(format!("u{}@example.com", idx)),
    );
    m.insert(touch("city"), InnerValue::Str("Jerusalem".into()));
    m.insert(touch("status"), InnerValue::Bool(idx.is_multiple_of(2)));
    InnerValue::Map(m)
}

async fn build_table_with_n(n: usize) -> shamir_engine::table::TableManager {
    let repo = Arc::new(InMemoryRepo::new());
    let instance = RepoInstance::new(
        "bench".into(),
        BoxRepo::InMemory(repo),
        vec![shamir_engine::table::TableConfig::new("rows".to_string())],
    );
    let table = instance.get_table("rows").await.unwrap();
    let interner = table.interner_for_test().get().await.unwrap();

    // Pre-intern the field names so we can build interned records directly.
    let touch = |s: &str| match interner.touch_ind(s).unwrap() {
        TouchInd::Exists(k) | TouchInd::New(k) => k,
    };
    let k_id = touch("id");
    let k_name = touch("name");
    let k_age = touch("age");
    let k_score = touch("score");
    let k_email = touch("email");
    let k_city = touch("city");
    let k_status = touch("status");
    let v_jerusalem = InnerValue::Str("Jerusalem".into());
    let v_active = InnerValue::Str("active".into());

    for i in 0..n {
        let mut m = new_map_wc(10);
        m.insert(k_id.clone(), InnerValue::Int(i as i64));
        m.insert(k_name.clone(), InnerValue::Str(format!("user-{}", i)));
        m.insert(k_age.clone(), InnerValue::Int((i % 100) as i64));
        m.insert(k_score.clone(), InnerValue::F64(i as f64 * 1.5));
        m.insert(
            k_email.clone(),
            InnerValue::Str(format!("u{}@example.com", i)),
        );
        m.insert(k_city.clone(), v_jerusalem.clone());
        // status = "active" for every row → WHERE matches all N
        m.insert(k_status.clone(), v_active.clone());
        table.insert(&InnerValue::Map(m)).await.unwrap();
    }

    table.create_index("status_idx", &["status"]).await.unwrap();
    table
}

fn main() {
    let mut h = Harness::new("select_pipeline", env!("CARGO_MANIFEST_DIR"));

    // ── Setup ────────────────────────────────────────────────────
    let interner: &'static Interner = Box::leak(Box::new(Interner::new()));
    for k in ["id", "name", "age", "score", "email", "city", "status"] {
        let _ = interner.touch_ind(k);
    }
    // ORDER BY below targets source fields, not projected output slots:
    // the output-slot key map stays empty. The `move` bench closures each
    // get a closure-owned clone so the shared (non-`Copy`) map is not
    // moved out from under the later registrations.
    let slot_keys = new_map();
    let records: Vec<(RecordId, InnerValue)> = (0..1000)
        .map(|i| (RecordId::new(), make_record(interner, i)))
        .collect();

    let select_5 = Select {
        items: vec![
            SelectItem::Field {
                path: field(interner, "id"),
                alias: OutputSlot(0),
            },
            SelectItem::Field {
                path: field(interner, "name"),
                alias: OutputSlot(1),
            },
            SelectItem::Field {
                path: field(interner, "age"),
                alias: OutputSlot(2),
            },
            SelectItem::Field {
                path: field(interner, "score"),
                alias: OutputSlot(3),
            },
            SelectItem::Field {
                path: field(interner, "email"),
                alias: OutputSlot(4),
            },
        ],
        distinct: false,
    };

    let select_all = Select {
        items: vec![SelectItem::All],
        distinct: false,
    };

    {
        let records = records.clone();
        let select_5 = select_5.clone();
        h.bench("apply_select_value/5_fields_1000_records", move || {
            black_box(
                apply_select_value(
                    &records,
                    &select_5,
                    interner,
                    ScalarResolver::builtins_only(),
                )
                .unwrap(),
            );
        });
    }
    {
        let records = records.clone();
        let select_all = select_all.clone();
        h.bench("apply_select_value/select_all_1000_records", move || {
            black_box(
                apply_select_value(
                    &records,
                    &select_all,
                    interner,
                    ScalarResolver::builtins_only(),
                )
                .unwrap(),
            );
        });
    }

    // Projected QueryValues for ORDER BY bench. Build once, clone per
    // iteration so the sort is the only measured work.
    let projected: Vec<QueryValue> = apply_select_value(
        &records,
        &select_5,
        interner,
        ScalarResolver::builtins_only(),
    )
    .unwrap();
    let order_by_single = OrderBy {
        items: vec![OrderByItem {
            field: field(interner, "age"),
            direction: OrderDirection::Asc,
            nulls: None,
        }],
    };
    let order_by_two = OrderBy {
        items: vec![
            OrderByItem {
                field: field(interner, "age"),
                direction: OrderDirection::Asc,
                nulls: None,
            },
            OrderByItem {
                field: field(interner, "name"),
                direction: OrderDirection::Asc,
                nulls: None,
            },
        ],
    };

    // `apply_order_by_qv` sorts in place — a shared `projected` would be
    // mutated by the first iteration and stay sorted for the rest, so a
    // fresh clone is required every iteration (`bench_batched`, setup
    // untimed).
    {
        let projected = projected.clone();
        let order_by_single = order_by_single.clone();
        let slot_keys = slot_keys.clone();
        h.bench_batched(
            "apply_order_by_qv/single_int_1000",
            move || projected.clone(),
            move |mut recs| {
                apply_order_by_qv(&mut recs, &order_by_single, interner, &slot_keys);
                black_box(recs);
            },
        );
    }
    {
        let projected = projected.clone();
        let order_by_two = order_by_two.clone();
        let slot_keys = slot_keys.clone();
        h.bench_batched(
            "apply_order_by_qv/two_fields_1000",
            move || projected.clone(),
            move |mut recs| {
                apply_order_by_qv(&mut recs, &order_by_two, interner, &slot_keys);
                black_box(recs);
            },
        );
    }

    // ── apply_pagination ────────────────────────────────────────
    // `apply_pagination` consumes its `Vec<QueryValue>` by value, so a
    // fresh clone per iteration is required here too.
    {
        let projected = projected.clone();
        h.bench_batched(
            "apply_pagination/skip_50_limit_100",
            move || projected.clone(),
            move |recs| {
                black_box(apply_pagination(
                    recs,
                    &Pagination::LimitOffset {
                        limit: Some(100),
                        offset: 50,
                    },
                    false,
                ));
            },
        );
    }
    {
        let projected = projected.clone();
        h.bench_batched(
            "apply_pagination/limit_10_from_1000",
            move || projected.clone(),
            move |recs| {
                black_box(apply_pagination(
                    recs,
                    &Pagination::LimitOffset {
                        limit: Some(10),
                        offset: 0,
                    },
                    false,
                ));
            },
        );
    }
    {
        let projected = projected.clone();
        h.bench_batched(
            "apply_pagination/count_total_1000",
            move || projected.clone(),
            move |recs| {
                black_box(apply_pagination(recs, &Pagination::None, true));
            },
        );
    }

    // ============================================================================
    // Opt #3a — end-to-end LIMIT push-down bench.
    //
    // Setup: a real `TableManager` (in-memory) with N records, all matching
    // the WHERE clause. Bench two shapes of the SAME page-of-10 query:
    //
    //   `pushdown_active` — plain `WHERE … LIMIT 10` (no ORDER BY / DISTINCT /
    //       GROUP BY / aggregates). With Opt #3a the read pipeline projects
    //       only the 10 page rows.
    //   `pushdown_disabled` — same WHERE / same LIMIT 10, but with
    //       `ORDER BY name ASC` added. ORDER BY disables the gate, so the
    //       pipeline must project every match before sorting + truncating —
    //       this is the "before" baseline for the push-down.
    //
    // Both shapes touch the same N records / same index plan; the delta is
    // the projection cost of `N - 10` rows. The ratio shows the asymptotic
    // win as N grows.
    //
    // Note: ORDER BY here is NOT served by a sorted index (none defined on
    // `name`), so the dispatcher uses `read_collecting`, NOT the
    // `order_limit_fast_path`. This isolates the projection cost the
    // push-down skips.
    // ============================================================================
    let setup_rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();

    // Capped at 2_000/5_000 (was 10_000/100_000): "pushdown_disabled" is a
    // full-table scan without the LIMIT pushdown, so cost is O(n) — at
    // 10_000 it already cost ~64ms/call, far above the ~10ms per-call
    // budget the harness now expects (it owns repetition count
    // externally; each call should stay a cheap unit).
    for &n in &[2_000usize, 5_000usize] {
        let table = setup_rt.block_on(build_table_with_n(n));

        // FK1: field paths carry resolved numeric `FieldTarget`s, built
        // through the TableManager's OWN interner — that dictionary owns
        // the numeric field IDs the read pipeline resolves against; no
        // named wire payload. The synthetic leaked interner above stays
        // only for the local-row microbench data, which is internally
        // consistent on its own.
        let tbl_interner = setup_rt
            .block_on(async { table.interner_for_test().get().await })
            .unwrap();
        let tfield = |name: &str| field(tbl_interner, name);

        // (A) push-down active: WHERE + LIMIT 10, no ORDER BY.
        let q_pushdown: ReadQuery = ReadQuery {
            from: TableRef::new("rows"),
            select: Select {
                items: vec![
                    SelectItem::Field {
                        path: tfield("name"),
                        alias: OutputSlot(0),
                    },
                    SelectItem::Field {
                        path: tfield("age"),
                        alias: OutputSlot(1),
                    },
                    SelectItem::Field {
                        path: tfield("score"),
                        alias: OutputSlot(2),
                    },
                    SelectItem::Field {
                        path: tfield("email"),
                        alias: OutputSlot(3),
                    },
                ],
                distinct: false,
            },
            r#where: Some(Filter::Eq {
                field: tfield("status"),
                value: FilterValue::String("active".into()),
            }),
            group_by: None,
            order_by: None,
            pagination: Pagination::LimitOffset {
                limit: Some(10),
                offset: 0,
            },
            count_total: false,
            temporal: Temporal::Latest,
            with_version: false,
            explain: false,
        };

        // (B) push-down disabled: same shape + ORDER BY name (no sorted
        //     index → falls to `read_collecting` which projects every
        //     match before sorting + truncating).
        let q_full: ReadQuery = {
            let mut q = q_pushdown.clone();
            q.order_by = Some(OrderBy {
                items: vec![OrderByItem {
                    field: tfield("name"),
                    direction: OrderDirection::Asc,
                    nulls: None,
                }],
            });
            q
        };

        {
            let table = table.clone();
            let q = q_pushdown.clone();
            h.bench_async(
                &format!("read_limit_pushdown/pushdown_active_N={n}"),
                move || {
                    let table = table.clone();
                    let q = q.clone();
                    async move {
                        let interner = table.interner_for_test().get().await.unwrap();
                        let refs = new_map();
                        let ctx = FilterContext::new(interner, &refs);
                        let r = table.read(&q, &ctx).await.unwrap();
                        black_box(r);
                    }
                },
            );
        }

        {
            let table = table.clone();
            let q = q_full.clone();
            h.bench_async(
                &format!("read_limit_pushdown/pushdown_disabled_N={n}"),
                move || {
                    let table = table.clone();
                    let q = q.clone();
                    async move {
                        let interner = table.interner_for_test().get().await.unwrap();
                        let refs = new_map();
                        let ctx = FilterContext::new(interner, &refs);
                        let r = table.read(&q, &ctx).await.unwrap();
                        black_box(r);
                    }
                },
            );
        }
    }

    h.run();
}
