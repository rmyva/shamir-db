//! Epic04/F (task #657) — `BatchOp::ForEach` execution-cost benchmarks.
//!
//! `BatchOp::ForEach` (Epic04, ADR + Phases B-E, commits `6ff521d5`,
//! `79510a13`, `7ed75075`, `f0ccf786`) is fully implemented, builder-wrapped,
//! unit-tested, and e2e-tested. This phase measures its execution cost
//! against the closest alternatives, so the numbers are interpretable, not
//! just absolute.
//!
//! Groups:
//! - `for_each/loop_over_flat_10` / `for_each/loop_over_flat_50` — a
//!   `ForEach` with a literal-array `over` of N elements and a 1-op body
//!   (an `Insert`), compared against `for_each/flat_batch_10` /
//!   `for_each/flat_batch_50` — a flat batch of N separate, hand-written
//!   `Insert` ops doing the equivalent work with no `ForEach` at all (what a
//!   caller would have to write client-side without the primitive). This is
//!   the primitive's core value proposition: does the loop-execution
//!   machinery (per-iteration body-planning reuse, per-iteration
//!   sub-`execute_batch` dispatch, result-list accumulation) cost more than
//!   just emitting N ops directly?
//! - `for_each/over_query_ref_10` — `over` sourced from a real `$query`
//!   column-ref (`@seed[].id`, resolved against a 10-row seed table),
//!   compared against `for_each/over_literal_10` — the identical 10-element
//!   literal array, same loop body. Isolates the cost of resolving `over`
//!   from a real column projection (touches the table/interner) vs. a
//!   pre-resolved literal.
//! - `for_each/nested_5x10` — an outer `ForEach` of 5 elements, each running
//!   an inner `ForEach` of 10 elements (50 total body executions: 5 outer
//!   iterations x 10 inner iterations, 1 insert each), compared against
//!   `for_each/flat_loop_50` — a single `ForEach` with 50 elements running
//!   the same 1-op insert body once each. Measures whether the "black box"
//!   body-planning-once-per-outer-node design (ADR Decision 1) has a
//!   measurable nesting tax.
//!
//! ## Measured results (this machine,
//! `CARGO_TARGET_DIR='<dedicated bench target dir>' cargo bench -p
//! shamir-engine --bench for_each_eval`, JIT-calibrated iteration counts —
//! actual run output):
//!
//! ```text
//! for_each/loop_over_flat_10        854 iters    1156355.74 ns/op
//! for_each/flat_batch_10           1313 iters     767519.04 ns/op
//! for_each/loop_over_flat_50        157 iters    5776631.21 ns/op
//! for_each/flat_batch_50            268 iters    3574447.01 ns/op
//! for_each/over_literal_10          824 iters    1117735.80 ns/op
//! for_each/over_query_ref_10        765 iters    1326289.67 ns/op
//! for_each/nested_5x10              165 iters    6428152.73 ns/op
//! for_each/flat_loop_50             182 iters    5777258.79 ns/op
//! ```
//!
//! ## Conclusion
//!
//! - **`ForEach` vs. an equivalent flat unrolled batch (angle 1):** `ForEach`
//!   carries real, measurable per-iteration overhead vs. a hand-written flat
//!   batch of the same N inserts — not a wash, and the gap is bigger than a
//!   rounding error. At N=10, `ForEach` (~1.156 ms) is ~1.51x the cost of the
//!   flat batch (~0.768 ms); at N=50, `ForEach` (~5.777 ms) is ~1.62x the
//!   flat batch (~3.574 ms). The ratio does not shrink with N -- if anything
//!   it grows slightly (1.51x -> 1.62x) -- so this is not a fixed one-time
//!   setup cost being amortized away at higher N; it behaves like a genuine
//!   per-iteration tax (each iteration pays its own sub-`execute_batch`
//!   dispatch, body-planning lookup, and result-list append on top of the
//!   flat batch's per-op cost). Reported honestly: today, writing N ops by
//!   hand is meaningfully cheaper (~35-38% less wall time) than using
//!   `ForEach` over the same N -- the primitive buys ergonomics and
//!   data-dependent iteration counts, not a performance win, and callers on
//!   a hot path with a known, fixed N should prefer emitting the ops
//!   directly.
//! - **Column-ref `over` vs. literal-array `over` (angle 2):** resolving
//!   `over` from a real `$query` column projection (`over_query_ref_10`,
//!   ~1.326 ms -- this batch also runs the extra `seed` `Read` op in the
//!   same batch) costs ~19% more than an already-materialized literal array
//!   of the same length (`over_literal_10`, ~1.118 ms). Since
//!   `over_query_ref_10`'s batch does genuinely more work (a full `Read` of
//!   the seed table plus the column-projection walk, on top of the
//!   10-iteration loop), this gap is consistent with a one-time
//!   resolution/projection cost paid once before the loop starts (per
//!   Epic04/D's "resolved exactly once" guarantee), not a per-iteration
//!   cost -- a modest, expected overhead for touching the table/interner
//!   once instead of using a pre-resolved literal.
//! - **Nested `ForEach` vs. a single flattened loop of equal total
//!   iterations (angle 3):** `nested_5x10` (5 outer x 10 inner = 50 body
//!   executions, ~6.428 ms) is ~11% slower than `flat_loop_50` (a single
//!   50-element loop, ~5.777 ms). This is a small but real nesting tax, not
//!   noise-level -- the outer loop's 5 iterations each pay their own
//!   sub-`execute_batch` dispatch into the inner `ForEach`'s already-planned
//!   body, and that extra dispatch layer is not free. It is far smaller than
//!   the flat-vs-`ForEach` gap from angle 1 (~11% vs. ~51-62%), so the ADR
//!   Decision 1 "plan the body once per outer node" design does limit the
//!   nesting cost to roughly one extra dispatch layer rather than compounding
//!   per nesting level -- but it is not literally free either.
//!
//! ## Representation (post-numeric-INSERT-template merge)
//!
//! The per-loop bound `user_id` workload is expressed through the CURRENT
//! typed row-builder path: `write::insert(..).row(doc()..)` with
//! `val::param(BIND_ROW)` (the ForEach binding slot) template values,
//! registered via `Batch::try_insert` against a `LocalFieldDictionary`
//! scope built from the real `orders` interner. Each iteration therefore
//! inserts the CURRENT loop element as `user_id` — the variable-value
//! workload is restored, not the previous fixed-literal fallback. The flat
//! comparison batch keeps its original per-op distinct literal `user_id`
//! (`val::lit(i)`), so the ForEach-vs-flat comparison still isolates the
//! loop machinery, not the write encoding. Dispatch/body/insert-op counts
//! are unchanged from the pre-merge bench.
//!
//! NOTE: the measured results below were taken with the pre-merge
//! fixed-literal fallback (`DVal` id-keyed literal records); re-run before
//! quoting post-merge numbers.

use std::rc::Rc;
use std::sync::Arc;

use bench_scale_tool::Harness;
use shamir_engine::query::batch::{
    execute_batch as execute_batch_raw, AccessGate, AdminExecutor, Authorized, BatchError,
    BatchLimits, BatchOp, BatchRequest, BatchResolver, BatchResponse, FunctionInvoker, QueryEntry,
    TableResolver,
};
use shamir_engine::repo::{BoxRepo, RepoInstance};
use shamir_engine::table::{TableConfig, TableManager};
use shamir_query_builder::batch::Batch;
use shamir_query_builder::query::Query;
use shamir_query_builder::val;
use shamir_query_builder::write::{self, doc, LocalFieldDictionary};
use shamir_query_types::batch::ForEachOp;
use shamir_query_types::filter::FilterValue;
use shamir_query_types::read::{BindingSlot, FieldId, NavStep, OpSlot, RefStep};
use shamir_query_types::TableRef;
use shamir_storage::error::DbResult;
use shamir_storage::storage_in_memory::InMemoryRepo;
use shamir_types::access::{AccessError, Action, Actor, ResourcePath};
use shamir_types::core::interner::TouchInd;
use shamir_types::types::common::{new_map, new_map_wc};
use shamir_types::types::value::InnerValue;

/// Bench-only always-allow [`AccessGate`] (#1199): this bench measures
/// execution mechanics, not the authorization seam, so the bypass is an
/// explicit, named choice rather than a silent default.
struct BenchAllowAll;

#[async_trait::async_trait]
impl AccessGate for BenchAllowAll {
    async fn check(
        &self,
        _actor: &Actor,
        _path: &ResourcePath,
        _action: Action,
    ) -> Result<(), AccessError> {
        Ok(())
    }
}

/// Pre-#1199 call shape, preserved for this bench: mints an [`Authorized`]
/// token via [`BenchAllowAll`] and calls the real `execute_batch`.
async fn execute_batch(
    request: &BatchRequest,
    resolver: &dyn BatchResolver,
    admin: Option<&dyn AdminExecutor>,
    invoker: Option<&dyn FunctionInvoker>,
    actor: Actor,
    db_name: &str,
) -> Result<BatchResponse, BatchError> {
    let auth = Authorized::authorize(request, actor, db_name, &BenchAllowAll)
        .await
        .expect("BenchAllowAll never denies");
    execute_batch_raw(auth, resolver, admin, invoker).await
}

/// A single-table resolver, same shape as `when_skip_eval.rs`.
struct Resolver {
    repo: RepoInstance,
}

#[async_trait::async_trait]
impl TableResolver for Resolver {
    async fn resolve(&self, table_ref: &TableRef) -> DbResult<TableManager> {
        self.repo.get_table(&table_ref.table).await
    }
}

#[async_trait::async_trait]
impl BatchResolver for Resolver {
    async fn resolve_repo(&self, _repo_name: &str) -> DbResult<shamir_engine::tx::RepoCore> {
        Ok(self.repo.core().clone())
    }
}

/// Build an in-memory repo with two tables: `rows` (pre-seeded, used for the
/// `$query` column-ref `over` case) and `orders` (write target for the loop
/// bodies / flat-batch inserts).
async fn make_repo_with_rows(n_rows: usize) -> RepoInstance {
    let repo = Arc::new(InMemoryRepo::new());
    let instance = RepoInstance::new(
        "bench".into(),
        BoxRepo::InMemory(repo),
        vec![
            TableConfig::new("rows".to_string()),
            TableConfig::new("orders".to_string()),
        ],
    );
    let table = instance.get_table("rows").await.unwrap();
    let interner = table.interner_for_test().get().await.unwrap();
    let touch = |s: &str| match interner.touch_ind(s).unwrap() {
        shamir_types::core::interner::TouchInd::Exists(k)
        | shamir_types::core::interner::TouchInd::New(k) => k,
    };
    let k_id = touch("id");
    for i in 0..n_rows {
        let mut m = new_map_wc(1);
        m.insert(k_id.clone(), InnerValue::Int(i as i64));
        table.insert(&InnerValue::Map(m)).await.unwrap();
    }
    instance
}

async fn rows_id_field_id(repo: &RepoInstance) -> FieldId {
    let table = repo.get_table("rows").await.unwrap();
    let interner = table.interner_for_test().get().await.unwrap();
    let key = match interner.touch_ind("id").unwrap() {
        shamir_types::core::interner::TouchInd::Exists(k)
        | shamir_types::core::interner::TouchInd::New(k) => k,
    };
    FieldId::new(key.id()).unwrap()
}

/// The numeric binding slot each ForEach declares for the current iteration's
/// element; the loop body's insert template references it via
/// `val::param(BIND_ROW)` (same shape as
/// `call_tx_tests.rs::foreach_committed_prefix_survives_a_later_iteration_abort`).
const BIND_ROW: u64 = 0;

/// Interner-backed `LocalFieldDictionary` scope over the `orders` table's
/// `user_id` / `note` spellings — the scope the typed insert builder lowers
/// its textual keys through.
async fn orders_scope(repo: &RepoInstance) -> Rc<LocalFieldDictionary> {
    let table = repo.get_table("orders").await.unwrap();
    let interner = table.interner_for_test().get().await.unwrap();
    let mut dict = LocalFieldDictionary::new();
    for name in ["user_id", "note"] {
        let id = match interner.touch_ind(name).unwrap() {
            TouchInd::Exists(k) | TouchInd::New(k) => k.id(),
        };
        dict.touch(name, FieldId::new(id).expect("interner ids are nonzero"))
            .expect("valid field id");
    }
    Rc::new(dict)
}

/// A single-op `Insert` batch whose body is one templated row:
/// `user_id` = the current loop element (`val::param(BIND_ROW)`),
/// `note` = a literal. Lowered through the dictionary scope by
/// `Batch::try_insert`, exactly like the production tx tests.
fn insert_order_body(scope: &Rc<LocalFieldDictionary>) -> BatchRequest {
    let mut body = Batch::new();
    body.id(100);
    body.try_insert(
        "ins",
        write::insert("orders").row(
            doc()
                .set("user_id", val::param(BIND_ROW))
                .expect("shallow param value")
                .set("note", "fe_bench")
                .expect("shallow literal value"),
        ),
        scope.as_ref(),
    )
    .expect("typed insert template lowers through the dictionary scope");
    body.build()
}

/// Wrap a `ForEachOp` as the sole top-level entry of a `BatchRequest`.
fn wrap_for_each(fe: ForEachOp) -> BatchRequest {
    let mut queries = new_map();
    queries.insert(
        OpSlot(0),
        QueryEntry {
            op: BatchOp::ForEach(fe),
            return_result: true,
            abort_on_skip: false,
            after: Vec::new(),
            when: None,
        },
    );
    BatchRequest::default()
        .with_id(1)
        .with_name(None)
        .with_transactional(false)
        .with_isolation(None)
        .with_visibility_wait(None)
        .with_durability(None)
        .with_index_visibility(None)
        .with_queries(queries)
        .with_return_all(true)
        .with_return_only(None)
        .with_limits(BatchLimits::default())
        .with_interner_epochs(Default::default())
        .with_scopes(Vec::new())
}

/// A `ForEach` over a literal-array `over` of `n` ints, 1-op insert body.
async fn build_for_each_literal(repo: &RepoInstance, n: usize) -> BatchRequest {
    let scope = orders_scope(repo).await;
    let fe = ForEachOp {
        over: FilterValue::Array((0..n as i64).map(FilterValue::Int).collect()),
        bind_row: BindingSlot(BIND_ROW),
        batch: insert_order_body(&scope),
    };
    wrap_for_each(fe)
}

/// A flat batch of `n` mutually independent `Insert` ops — the equivalent
/// hand-written client-side work with no `ForEach` at all. Same typed
/// row-builder path as the loop bodies, but `user_id` is a per-op distinct
/// literal (`val::lit(i)` — the loop's body would see element `i` via the
/// binding slot), so the comparison isolates the `ForEach` machinery, not
/// the write encoding. One op per row: same insert-op count as before.
async fn build_flat_insert_batch(repo: &RepoInstance, n: usize) -> BatchRequest {
    let scope = orders_scope(repo).await;
    let mut batch = Batch::new();
    batch.id(1);
    for i in 0..n {
        batch
            .try_insert(
                format!("ins_{i}"),
                write::insert("orders").row(
                    doc()
                        .set("user_id", val::lit(i as i64))
                        .expect("shallow literal value")
                        .set("note", "fe_bench")
                        .expect("shallow literal value"),
                ),
                scope.as_ref(),
            )
            .expect("typed flat insert lowers through the dictionary scope");
    }
    batch.build()
}

/// A `ForEach` over a real `$query` column-ref `over` (`@seed[].id`),
/// resolved against a `seed` read of the `rows` table, plus the `ForEach`
/// itself, in one batch. The iteration count is whatever the caller
/// pre-seeded the `rows` table with (see `make_repo_with_rows`).
async fn build_for_each_query_ref_batch(repo: &RepoInstance, id_field: FieldId) -> BatchRequest {
    let scope = orders_scope(repo).await;
    let fe = ForEachOp {
        over: FilterValue::QueryRef {
            reference: RefStep {
                op: OpSlot(0),
                steps: vec![NavStep::All, NavStep::Field(id_field)],
            },
        },
        bind_row: BindingSlot(BIND_ROW),
        batch: insert_order_body(&scope),
    };
    let mut queries = new_map();
    queries.insert(
        OpSlot(0),
        QueryEntry {
            op: BatchOp::Read(
                Query::from("rows")
                    .build()
                    .expect("scope-free read of `rows` builds"),
            ),
            return_result: true,
            abort_on_skip: false,
            after: Vec::new(),
            when: None,
        },
    );
    queries.insert(
        OpSlot(1),
        QueryEntry {
            op: BatchOp::ForEach(fe),
            return_result: true,
            abort_on_skip: false,
            after: vec![OpSlot(0)],
            when: None,
        },
    );
    BatchRequest::default()
        .with_id(1)
        .with_name(None)
        .with_transactional(false)
        .with_isolation(None)
        .with_visibility_wait(None)
        .with_durability(None)
        .with_index_visibility(None)
        .with_queries(queries)
        .with_return_all(true)
        .with_return_only(None)
        .with_limits(BatchLimits::default())
        .with_interner_epochs(Default::default())
        .with_scopes(Vec::new())
}

/// Nested `ForEach`: outer loop of `outer_n` elements, each running an inner
/// `ForEach` of `inner_n` elements (1-op insert body) — `outer_n * inner_n`
/// total body executions.
async fn build_nested_for_each(
    repo: &RepoInstance,
    outer_n: usize,
    inner_n: usize,
) -> BatchRequest {
    let scope = orders_scope(repo).await;
    let mut inner = Batch::new();
    inner.id(200);
    inner.for_each(
        "inner",
        FilterValue::Array((0..inner_n as i64).map(FilterValue::Int).collect()),
        BIND_ROW,
        insert_order_body(&scope),
    );
    let inner_batch = inner.build();

    let outer_fe = ForEachOp {
        over: FilterValue::Array((0..outer_n as i64).map(FilterValue::Int).collect()),
        bind_row: BindingSlot(BIND_ROW),
        batch: inner_batch,
    };
    wrap_for_each(outer_fe)
}

fn main() {
    let mut h = Harness::new("for_each_eval", env!("CARGO_MANIFEST_DIR"));

    // Shared `Arc` so each reusable setup closure can hold its own handle
    // without moving (or borrowing across awaits) the single runtime.
    let rt = std::sync::Arc::new(
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap(),
    );

    // ── angle 1: for_each vs. flat unrolled batch, N=10 and N=50 ─────────
    for &n in &[10usize, 50usize] {
        {
            let repo = rt.block_on(make_repo_with_rows(0));
            // Closure-owned clone: the setup closure below is `move`, so it
            // captures THIS Arc handle; the outer `rt` stays reusable for
            // every subsequent registration.
            let rt = std::sync::Arc::clone(&rt);
            h.bench_batched_async(
                &format!("for_each/loop_over_flat_{n}"),
                move || {
                    let rt = std::sync::Arc::clone(&rt);
                    let resolver = Resolver { repo: repo.clone() };
                    let request = rt.block_on(build_for_each_literal(&repo, n));
                    async move { (resolver, request) }
                },
                move |(resolver, request)| async move {
                    let resp =
                        execute_batch(&request, &resolver, None, None, Actor::System, "bench")
                            .await
                            .unwrap();
                    std::hint::black_box(resp);
                },
            );
        }
        {
            let repo = rt.block_on(make_repo_with_rows(0));
            let rt = std::sync::Arc::clone(&rt);
            h.bench_batched_async(
                &format!("for_each/flat_batch_{n}"),
                move || {
                    let rt = std::sync::Arc::clone(&rt);
                    let resolver = Resolver { repo: repo.clone() };
                    let request = rt.block_on(build_flat_insert_batch(&repo, n));
                    async move { (resolver, request) }
                },
                move |(resolver, request)| async move {
                    let resp =
                        execute_batch(&request, &resolver, None, None, Actor::System, "bench")
                            .await
                            .unwrap();
                    std::hint::black_box(resp);
                },
            );
        }
    }

    // ── angle 2: over as $query column-ref vs. literal array, N=10 ───────
    {
        let repo = rt.block_on(make_repo_with_rows(10));
        let rt = std::sync::Arc::clone(&rt);
        h.bench_batched_async(
            "for_each/over_literal_10",
            move || {
                let rt = std::sync::Arc::clone(&rt);
                let resolver = Resolver { repo: repo.clone() };
                let request = rt.block_on(build_for_each_literal(&repo, 10));
                async move { (resolver, request) }
            },
            move |(resolver, request)| async move {
                let resp = execute_batch(&request, &resolver, None, None, Actor::System, "bench")
                    .await
                    .unwrap();
                std::hint::black_box(resp);
            },
        );
    }
    {
        let repo = rt.block_on(make_repo_with_rows(10));
        let rt = std::sync::Arc::clone(&rt);
        h.bench_batched_async(
            "for_each/over_query_ref_10",
            move || {
                let rt = std::sync::Arc::clone(&rt);
                let resolver = Resolver { repo: repo.clone() };
                let request = {
                    let id_field = rt.block_on(rows_id_field_id(&repo));
                    rt.block_on(build_for_each_query_ref_batch(&repo, id_field))
                };
                async move { (resolver, request) }
            },
            move |(resolver, request)| async move {
                let resp = execute_batch(&request, &resolver, None, None, Actor::System, "bench")
                    .await
                    .unwrap();
                std::hint::black_box(resp);
            },
        );
    }

    // ── angle 3: nested ForEach (5x10) vs. a single flattened 50-loop ────
    {
        let repo = rt.block_on(make_repo_with_rows(0));
        let rt = std::sync::Arc::clone(&rt);
        h.bench_batched_async(
            "for_each/nested_5x10",
            move || {
                let rt = std::sync::Arc::clone(&rt);
                let resolver = Resolver { repo: repo.clone() };
                let request = rt.block_on(build_nested_for_each(&repo, 5, 10));
                async move { (resolver, request) }
            },
            move |(resolver, request)| async move {
                let resp = execute_batch(&request, &resolver, None, None, Actor::System, "bench")
                    .await
                    .unwrap();
                std::hint::black_box(resp);
            },
        );
    }
    {
        let repo = rt.block_on(make_repo_with_rows(0));
        let rt = std::sync::Arc::clone(&rt);
        h.bench_batched_async(
            "for_each/flat_loop_50",
            move || {
                let rt = std::sync::Arc::clone(&rt);
                let resolver = Resolver { repo: repo.clone() };
                let request = rt.block_on(build_for_each_literal(&repo, 50));
                async move { (resolver, request) }
            },
            move |(resolver, request)| async move {
                let resp = execute_batch(&request, &resolver, None, None, Actor::System, "bench")
                    .await
                    .unwrap();
                std::hint::black_box(resp);
            },
        );
    }

    h.run();
}
