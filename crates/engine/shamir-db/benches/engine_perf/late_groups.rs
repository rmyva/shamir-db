//! GROUP BY e2e, changefeed/validator overhead and nested-batch groups —
//! extracted from `engine_perf.rs` to keep the binary root under the
//! 1000-line layout limit.

use std::hint::black_box;
use std::sync::Arc;

use bench_scale_tool::Harness;
use shamir_collections::new_map;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::query::Query;
use shamir_query_builder::select;
use shamir_query_builder::write;
use tokio::runtime::Runtime;

use super::common::*;

pub(crate) fn register_late_groups(h: &mut Harness, rt: &Runtime) {
    // ═══════════════════════════════════════════════════════════════════
    // GROUP BY + aggregation e2e
    // ═══════════════════════════════════════════════════════════════════

    {
        let (shamir, scope) = block_on_setup(rt, seeded_scoped(1000, false));

        let resolver = bench_scope::resolver(&scope);
        let mut b_sum = Batch::new();
        b_sum
            .id(1)
            .try_query(
                "g",
                Query::from("users")
                    .with_scope(std::rc::Rc::clone(&resolver))
                    .select([
                        select::field(&*resolver, "city").expect("city select"),
                        select::sum(&*resolver, "score", 1).expect("sum select"),
                        select::count_all(2),
                    ])
                    .group_by_many(["city"]),
            )
            .expect("group sum build");
        let req_group_sum = b_sum.build();

        let mut b_avg = Batch::new();
        b_avg
            .id(2)
            .try_query(
                "g",
                Query::from("users")
                    .with_scope(std::rc::Rc::clone(&resolver))
                    .select([
                        select::field(&*resolver, "city").expect("city select"),
                        select::avg(&*resolver, "score", 1).expect("avg select"),
                    ])
                    .group_by_many(["city"]),
            )
            .expect("group avg build");
        let req_group_avg = b_avg.build();

        {
            let shamir = Arc::clone(&shamir);
            let req = req_group_sum.clone();
            h.bench_async("group_by_e2e/sum_count_by_city_1000", move || {
                let s = Arc::clone(&shamir);
                let req = req.clone();
                async move {
                    black_box(s.execute("bench", &req).await.unwrap());
                }
            });
        }
        {
            let shamir = Arc::clone(&shamir);
            let req = req_group_avg.clone();
            h.bench_async("group_by_e2e/avg_by_city_1000", move || {
                let s = Arc::clone(&shamir);
                let req = req.clone();
                async move {
                    black_box(s.execute("bench", &req).await.unwrap());
                }
            });
        }
    }

    // ═══════════════════════════════════════════════════════════════════
    // B1a — changefeed emission overhead
    //
    // Regression guard: overhead of `emit_nontx_changefeed` on a single
    // insert when (a) no subscriber is attached, and (b) one subscriber
    // is holding a `broadcast::Receiver`.
    // ═══════════════════════════════════════════════════════════════════

    {
        // (a) no_subscribers.
        {
            let (shamir, scope) = block_on_setup(rt, seeded_scoped(100, false));
            let req = super::req_single_insert(&scope);
            h.bench_async("changefeed_overhead/no_subscribers", move || {
                let s = Arc::clone(&shamir);
                let r = req.clone();
                async move {
                    s.execute("bench", &r).await.unwrap();
                }
            });
        }
        // (b) with_subscriber — one live broadcast::Receiver held for the
        //     duration; never polled (measures send-side cost only).
        {
            let (shamir, scope) = block_on_setup(rt, seeded_scoped(100, false));
            let _subscriber = rt
                .block_on(shamir.subscribe_changelog("bench", "main"))
                .expect("subscribe succeeds")
                .expect("benchmark repo exists");
            let req = super::req_single_insert(&scope);
            h.bench_async("changefeed_overhead/with_subscriber", move || {
                let s = Arc::clone(&shamir);
                let r = req.clone();
                async move {
                    s.execute("bench", &r).await.unwrap();
                }
            });
        }
    }
    // ═══════════════════════════════════════════════════════════════════
    // B1b — validator dispatch overhead

    {
        use shamir_db::engine::validator::WriteOp;

        // (a) no_validators.
        {
            let (shamir, scope) = block_on_setup(rt, seeded_scoped(100, false));
            let req = super::req_single_insert(&scope);
            h.bench_async("validator_overhead/no_validators", move || {
                let s = Arc::clone(&shamir);
                let r = req.clone();
                async move {
                    s.execute("bench", &r).await.unwrap();
                }
            });
        }

        // (b) one_validator — minimal WASM module (no exported functions,
        //     vacuous accept) bound to `users` for Insert ops.
        {
            const NOOP_VALIDATOR_WAT: &str = r#"
(module
  (memory (export "memory") 2)
  (global $bump (mut i32) (i32.const 1024))
  (data (i32.const 512) "\c0")
  (func (export "shamir_alloc") (param $len i32) (result i32)
    (local $ptr i32)
    (local.set $ptr (global.get $bump))
    (global.set $bump (i32.add (global.get $bump) (local.get $len)))
    (local.get $ptr)
  )
  (func (export "shamir_call") (param $ptr i32) (param $len i32) (result i64)
    (i64.or
      (i64.shl (i64.const 512) (i64.const 32))
      (i64.const 1)
    )
  )
)
"#;
            let (shamir, scope) = rt.block_on(async {
                let s = seeded(100, false).await;
                let noop_wasm = wat::parse_str(NOOP_VALIDATOR_WAT).unwrap();
                s.create_validator_from_wasm("v_bench_noop", &noop_wasm, false)
                    .await
                    .expect("create validator");
                s.bind_validator(
                    "bench",
                    "main",
                    "users",
                    "v_bench_noop",
                    vec![WriteOp::Insert],
                    1000,
                )
                .await
                .expect("bind validator");
                let scope = bench_scope::acquire(&s, "bench", "main", USER_FIELDS).await;
                (s, scope)
            });
            let req = super::req_single_insert(&scope);
            h.bench_async("validator_overhead/one_validator", move || {
                let s = Arc::clone(&shamir);
                let r = req.clone();
                async move {
                    s.execute("bench", &r).await.unwrap();
                }
            });
        }
    }

    // ═══════════════════════════════════════════════════════════════════
    // P7 — nested-batch overhead
    //
    // Measures the overhead introduced by `BatchOp::Batch` (sub_batch) —
    // bind-resolution, recursive execution, and result-wrapping — versus
    // the same logical work expressed as sibling ops in a flat batch.
    // ═══════════════════════════════════════════════════════════════════

    {
        const N: usize = 1_000;
        const TARGET: &str = "u00000999";
        const SCORE: i64 = 42;

        let (shamir, scope) = block_on_setup(rt, seeded_scoped(N, false));

        // ── flat request ───────────────────────────────────────────────
        let resolver = bench_scope::resolver(&scope);
        let req_flat = {
            let mut b = Batch::new();
            b.id(1).return_flagged();
            b.try_query(
                "user",
                Query::from("users")
                    .where_eq("id", TARGET)
                    .with_scope(std::rc::Rc::clone(&resolver)),
            )
            .expect("flat user read build");
            b.try_upsert(
                "write",
                write::upsert("users")
                    .scoped(std::rc::Rc::clone(&resolver))
                    .key(shamir_query_builder::doc! { "id" => TARGET })
                    .value(shamir_query_builder::doc! {
                        "id" => TARGET,
                        "score" => SCORE,
                        "name" => "Bench",
                        "active" => true,
                    }),
            )
            .expect("flat upsert build");
            b.scopes([scope.stable.clone()]);
            b.build()
        };

        // ── nested request ─────────────────────────────────────────────
        let req_nested = {
            let inner = {
                let mut ib = Batch::new();
                ib.id(1).return_flagged();
                ib.try_upsert(
                    "write",
                    write::upsert("users")
                        .scoped(std::rc::Rc::clone(&resolver))
                        .key(shamir_query_builder::doc! { "id" => TARGET })
                        .value(shamir_query_builder::doc! {
                            "id" => TARGET,
                            "score" => SCORE,
                            "name" => "Bench",
                            "active" => true,
                        }),
                )
                .expect("inner upsert build");
                ib.build()
            };

            let mut ob = Batch::new();
            ob.id(1).return_flagged();
            let user_handle = ob
                .try_query(
                    "user",
                    Query::from("users")
                        .where_eq("id", TARGET)
                        .with_scope(std::rc::Rc::clone(&resolver)),
                )
                .expect("nested user read build");
            let uid_ref = user_handle
                .first()
                .field(
                    &*resolver,
                    [shamir_query_builder::val::NavStepInput::Key(
                        "id".to_string(),
                    )],
                )
                .expect("uid ref build");
            let mut bind = new_map();
            bind.insert(shamir_query_types::read::BindingSlot(0), uid_ref);
            ob.sub_batch("proc", inner, bind);
            ob.scopes([scope.stable.clone()]);
            ob.build()
        };

        {
            let shamir = Arc::clone(&shamir);
            let req = req_flat.clone();
            h.bench_async("nested_batch/flat", move || {
                let s = Arc::clone(&shamir);
                let r = req.clone();
                async move {
                    s.execute("bench", &r).await.unwrap();
                }
            });
        }

        {
            let shamir = Arc::clone(&shamir);
            let req = req_nested.clone();
            h.bench_async("nested_batch/nested", move || {
                let s = Arc::clone(&shamir);
                let r = req.clone();
                async move {
                    s.execute("bench", &r).await.unwrap();
                }
            });
        }
    }
}
