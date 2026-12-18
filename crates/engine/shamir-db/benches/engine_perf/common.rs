use std::rc::Rc;
use std::sync::Arc;

use shamir_db::engine::repo::{BoxRepoFactory, RepoConfig};
use shamir_db::engine::table::TableConfig;
use shamir_db::query::batch::BatchRequest;
use shamir_db::ShamirDb;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl;
use shamir_query_builder::filter::{self as f};
use shamir_query_builder::query::Query;
use shamir_query_builder::select;
use shamir_query_builder::write;
use tokio::runtime::Runtime;

#[path = "bench_scope.rs"]
pub(crate) mod bench_scope;

use bench_scope::BenchScope;

/// Every field spelling the `users` bench records carry — touched in the
/// repo interner and lowered through the same dictionary at build time.
pub(crate) const USER_FIELDS: &[&str] = &[
    "id",
    "name",
    "email",
    "age",
    "city",
    "score",
    "active",
    "created_at_ns",
    "tags",
];

// --------------------------------------------------------------------------
// Test-data generator — realistic-ish user records
// --------------------------------------------------------------------------
//
// Each generated record carries: stable `id`, `name` (mixed first+last
// from small pools), `email`, `age` 18..=77, `city` from 8-pool,
// pseudo-random `score` 0..1000, `active` boolean, `created_at_ns`,
// `tags` array of two strings. Enough variation to exercise interner
// growth and to make filter selectivity non-trivial.

const FIRST_NAMES: &[&str] = &[
    "Alice", "Bob", "Carol", "David", "Eve", "Frank", "Grace", "Henry",
];
const LAST_NAMES: &[&str] = &["Smith", "Jones", "Brown", "Davis", "Miller", "Wilson"];
const CITIES: &[&str] = &[
    "NYC", "LA", "SF", "Chicago", "Boston", "Seattle", "Austin", "Miami",
];
const DOMAINS: &[&str] = &["example.com", "test.org", "demo.io"];

pub(super) fn gen_user(i: usize) -> write::Doc {
    let doc = write::doc()
        .set("id", format!("u{:08}", i))
        .expect("id field")
        .set(
            "name",
            format!(
                "{} {}",
                FIRST_NAMES[i % FIRST_NAMES.len()],
                LAST_NAMES[(i / FIRST_NAMES.len()) % LAST_NAMES.len()]
            ),
        )
        .expect("name field")
        .set("email", format!("user{}@{}", i, DOMAINS[i % DOMAINS.len()]))
        .expect("email field")
        .set("age", 18 + ((i * 37) % 60) as i64)
        .expect("age field")
        .set("city", CITIES[i % CITIES.len()])
        .expect("city field")
        .set("score", ((i * 7919) % 1000) as i64)
        .expect("score field")
        .set("active", !i.is_multiple_of(3))
        .expect("active field")
        .set(
            "created_at_ns",
            1_700_000_000_000_000_000_i64 + (i as i64 * 60_000_000_000),
        )
        .expect("created_at_ns field");
    doc.set(
        "tags",
        vec![format!("tag_{}", i % 10), format!("tag_{}", (i / 10) % 7)],
    )
    .expect("tags field")
}

// --------------------------------------------------------------------------
// Setup helpers
// --------------------------------------------------------------------------

/// Run an async setup future on a worker thread with an 8 MiB stack. Bench
/// fixtures (`seeded`, `seed_users`, `create_*_index`) generate deep async
/// state machines that, under `profile.bench` (opt-level=0), overflow the
/// ~1 MiB Windows main-thread stack — see `docs/dev-artifacts/perf/sefer-alloc-rollout-…`.
/// All bench-setup `rt.block_on(...)` calls should route through this helper.
pub(super) fn block_on_setup<F>(rt: &Runtime, fut: F) -> F::Output
where
    F: std::future::Future + Send + 'static,
    F::Output: Send + 'static,
{
    let handle = rt.handle().clone();
    std::thread::Builder::new()
        .stack_size(8 * 1024 * 1024)
        .spawn(move || handle.block_on(fut))
        .expect("spawn fat-stack setup thread")
        .join()
        .expect("setup thread panicked")
}

pub(super) async fn fresh_db() -> Arc<ShamirDb> {
    let shamir = Arc::new(ShamirDb::init_memory().await.expect("init"));
    shamir.create_db("bench").await.expect("create_db");
    let cfg =
        RepoConfig::new("main", BoxRepoFactory::in_memory()).add_table(TableConfig::new("users"));
    shamir.add_repo("bench", cfg).await.expect("add_repo");
    shamir
}

#[cfg(feature = "fjall")]
pub(super) async fn fresh_db_fjall(path: &std::path::Path) -> Arc<ShamirDb> {
    fresh_db_with(BoxRepoFactory::fjall(path.to_path_buf())).await
}

async fn fresh_db_with(factory: BoxRepoFactory) -> Arc<ShamirDb> {
    let shamir = Arc::new(ShamirDb::init_memory().await.expect("init"));
    shamir.create_db("bench").await.expect("create_db");
    let cfg = RepoConfig::new("main", factory).add_table(TableConfig::new("users"));
    shamir.add_repo("bench", cfg).await.expect("add_repo");
    shamir
}

// MemBuffer-wrapped variants — measure the wrapper overhead.
// Today MemBufferStore is a passthrough proxy, so these should
// produce numbers indistinguishable from the raw backend.
pub(super) async fn fresh_db_membuffer_in_memory() -> Arc<ShamirDb> {
    use shamir_storage::storage_membuffer::MemBufferConfig;
    fresh_db_with(BoxRepoFactory::membuffer(
        BoxRepoFactory::in_memory(),
        MemBufferConfig::default(),
    ))
    .await
}

#[cfg(feature = "fjall")]
pub(super) async fn fresh_db_membuffer_fjall(path: &std::path::Path) -> Arc<ShamirDb> {
    use shamir_storage::storage_membuffer::MemBufferConfig;
    fresh_db_with(BoxRepoFactory::membuffer(
        BoxRepoFactory::fjall(path.to_path_buf()),
        MemBufferConfig::default(),
    ))
    .await
}

/// Seed `n` records via a single `insert_into` op (does NOT scan).
async fn seed_users(shamir: &ShamirDb, n: usize) {
    let scope = bench_scope::acquire(shamir, "bench", "main", USER_FIELDS).await;
    let req = {
        let resolver = bench_scope::resolver(&scope);
        let values: Vec<write::Doc> = (0..n).map(gen_user).collect();
        let mut b = Batch::new();
        b.id(1)
            .return_flagged()
            .try_insert("ins", write::insert("users").rows(values), &*resolver)
            .expect("seed insert build");
        b.scopes([scope.stable]);
        b.build()
    };
    shamir.execute("bench", &req).await.expect("seed");
}

pub(super) async fn create_index(
    shamir: &ShamirDb,
    table: &str,
    index_name: &str,
    field: &str,
    unique: bool,
) {
    create_index_inner(shamir, table, index_name, field, unique, false).await
}

pub(super) async fn create_sorted_index(
    shamir: &ShamirDb,
    table: &str,
    index_name: &str,
    field: &str,
) {
    create_index_inner(shamir, table, index_name, field, false, true).await
}

/// Like `create_sorted_index` but also sets `include: [[include_field]]` so
async fn create_index_inner(
    shamir: &ShamirDb,
    table: &str,
    index_name: &str,
    field: &str,
    unique: bool,
    sorted: bool,
) {
    let scope = bench_scope::acquire(shamir, "bench", "main", &[field]).await;
    let op = {
        let resolver = bench_scope::resolver(&scope);
        let mut idx = ddl::create_index(index_name, table).field(field);
        if unique {
            idx = idx.unique();
        }
        if sorted {
            idx = idx.sorted();
        }
        idx.build(&*resolver).expect("create index build")
    };
    let mut b = Batch::new();
    b.id(2).create_index("i", op);
    b.scopes([scope.stable]);
    let req = b.build();
    shamir.execute("bench", &req).await.expect("create index");
}

/// Build a populated table; optionally with a regular (non-unique)
/// index on `id`. Regular indexes are what the read planner consumes
/// today (`try_plan_index_scan`) — unique indexes are stored separately
/// and the read planner doesn't currently look at them, so to get a
/// fair "with index" baseline we create a regular one.
/// [`seeded`] plus the bench's wire scope: every op factory takes the
/// acquired [`BenchScope`] (interner ids + `ScopeTable`), so fixtures that
/// hand a request factory to a bench loop need both halves together.
pub(super) async fn seeded_scoped(n: usize, with_id_index: bool) -> (Arc<ShamirDb>, BenchScope) {
    let shamir = seeded(n, with_id_index).await;
    let scope = bench_scope::acquire(&shamir, "bench", "main", USER_FIELDS).await;
    (shamir, scope)
}

pub(super) async fn seeded(n: usize, with_id_index: bool) -> Arc<ShamirDb> {
    let shamir = fresh_db().await;
    seed_users(&shamir, n).await;
    if with_id_index {
        create_index(&shamir, "users", "by_id", "id", false).await;
    }
    shamir
}

pub(super) async fn seed_users_inner(shamir: &ShamirDb, n: usize, table: &str) {
    let scope = bench_scope::acquire(shamir, "bench", "main", USER_FIELDS).await;
    for chunk_start in (0..n).step_by(50) {
        let chunk_end = (chunk_start + 50).min(n);
        let req = {
            let resolver = bench_scope::resolver(&scope);
            let values: Vec<write::Doc> = (chunk_start..chunk_end).map(gen_user).collect();
            let mut b = Batch::new();
            b.id(chunk_start as u64)
                .try_insert("s", write::insert(table).rows(values), &*resolver)
                .expect("chunk insert build");
            b.scopes([scope.stable.clone()]);
            b.build()
        };
        shamir.execute("bench", &req).await.unwrap();
    }
}

// --------------------------------------------------------------------------
// Op factories — keeps the bench loops short
// --------------------------------------------------------------------------

pub(super) fn req_set_one(scope: &BenchScope, target_id: &str, score: i64) -> BatchRequest {
    let resolver = bench_scope::resolver(scope);
    let mut b = Batch::new();
    b.id(1)
        .return_flagged()
        .try_upsert(
            "s",
            write::upsert("users")
                .key(write::doc().set("id", target_id).expect("key field"))
                .value(
                    write::doc()
                        .set("id", target_id)
                        .expect("id field")
                        .set("score", score)
                        .expect("score field")
                        .set("name", "Updated")
                        .expect("name field")
                        .set("active", true)
                        .expect("active field"),
                )
                .scoped(Rc::clone(&resolver)),
        )
        .unwrap();
    b.scopes([scope.stable.clone()]);
    b.build()
}

pub(super) fn req_read_by_id(scope: &BenchScope, target_id: &str) -> BatchRequest {
    let mut b = Batch::new();
    b.id(2)
        .try_query(
            "r",
            Query::from("users")
                .where_eq("id", target_id)
                .with_scope(bench_scope::resolver(scope)),
        )
        .expect("read by id build");
    b.build()
}

pub(super) fn req_read_by_city(scope: &BenchScope, city: &str) -> BatchRequest {
    let mut b = Batch::new();
    b.id(3)
        .try_query(
            "r",
            Query::from("users")
                .where_eq("city", city)
                .with_scope(bench_scope::resolver(scope)),
        )
        .expect("read by city build");
    b.build()
}

pub(super) fn req_update_by_id(scope: &BenchScope, target_id: &str) -> BatchRequest {
    let resolver = bench_scope::resolver(scope);
    let mut b = Batch::new();
    b.id(4)
        .return_flagged()
        .try_update(
            "u",
            write::update("users")
                .where_(f::eq(&*resolver, "id", target_id).expect("id filter"))
                .set(write::doc().set("score", 1234).expect("score field"))
                .scoped(Rc::clone(&resolver)),
        )
        .unwrap();
    b.scopes([scope.stable.clone()]);
    b.build()
}

pub(super) fn req_delete_by_id(scope: &BenchScope, target_id: &str) -> BatchRequest {
    let resolver = bench_scope::resolver(scope);
    let mut b = Batch::new();
    b.id(5)
        .return_flagged()
        .try_delete(
            "d",
            write::delete("users").where_(f::eq(&*resolver, "id", target_id).expect("id filter")),
        )
        .unwrap();
    b.scopes([scope.stable.clone()]);
    b.build()
}

pub(super) fn req_read_complex_filter(scope: &BenchScope) -> BatchRequest {
    let mut b = Batch::new();
    let _ = b.id(6).try_query(
        "r",
        Query::from("users")
            .where_gte("age", 30)
            .where_lte("age", 50)
            .where_group_or(|conds| conds.where_eq("city", "NYC").where_eq("city", "LA"))
            .with_scope(bench_scope::resolver(scope)),
    );
    b.build()
}

pub(super) fn req_read_with_order_limit(scope: &BenchScope) -> BatchRequest {
    let mut b = Batch::new();
    let _ = b.id(7).try_query(
        "r",
        Query::from("users")
            .order_by_desc("score")
            .limit(10)
            .with_scope(bench_scope::resolver(scope)),
    );
    b.build()
}

pub(super) fn req_read_with_order_limit_asc(scope: &BenchScope) -> BatchRequest {
    let mut b = Batch::new();
    let _ = b.id(8).try_query(
        "r",
        Query::from("users")
            .order_by_asc("score")
            .limit(10)
            .with_scope(bench_scope::resolver(scope)),
    );
    b.build()
}

pub(super) fn req_count_all(scope: &BenchScope) -> BatchRequest {
    let mut b = Batch::new();
    let _ = b.id(9).try_query(
        "c",
        Query::from("users")
            .select([select::count_all(0)])
            .with_scope(bench_scope::resolver(scope)),
    );
    b.build()
}

pub(super) fn req_count_with_filter(scope: &BenchScope, city: &str) -> BatchRequest {
    let mut b = Batch::new();
    let _ = b.id(10).try_query(
        "c",
        Query::from("users")
            .where_eq("city", city)
            .select([select::count_all(0)])
            .with_scope(bench_scope::resolver(scope)),
    );
    b.build()
}

pub(super) fn req_min_max_score(scope: &BenchScope) -> BatchRequest {
    let mut b = Batch::new();
    let resolver = bench_scope::resolver(scope);
    let _ = b.id(11).try_query(
        "mm",
        Query::from("users")
            .select([
                select::min(&*resolver, "score", 0).expect("min select"),
                select::max(&*resolver, "score", 1).expect("max select"),
            ])
            .with_scope(resolver),
    );
    b.build()
}

/// MIN(score) ONLY — eligible for Q1 sorted-index fast-path
/// (single aggregate, no other select items, no filter/order/etc).
pub(super) fn req_min_score(scope: &BenchScope) -> BatchRequest {
    let mut b = Batch::new();
    let resolver = bench_scope::resolver(scope);
    let _ = b.id(12).try_query(
        "m",
        Query::from("users")
            .select([select::min(&*resolver, "score", 0).expect("min select")])
            .with_scope(resolver),
    );
    b.build()
}

pub(super) fn req_range_age(scope: &BenchScope) -> BatchRequest {
    let mut b = Batch::new();
    let _ = b.id(13).try_query(
        "r",
        Query::from("users")
            .where_between("age", 30, 35)
            .with_scope(bench_scope::resolver(scope)),
    );
    b.build()
}

pub(super) fn req_bulk_insert(scope: &BenchScope, start: usize, count: usize) -> BatchRequest {
    let values: Vec<write::Doc> = (start..start + count).map(gen_user).collect();
    let resolver = bench_scope::resolver(scope);
    let mut b = Batch::new();
    b.id(14)
        .return_flagged()
        .try_insert("ins", write::insert("users").rows(values), &*resolver)
        .expect("bulk insert build");
    b.scopes([scope.stable.clone()]);
    b.build()
}

pub(super) fn req_batch_independent_reads(scope: &BenchScope) -> BatchRequest {
    let mut b = Batch::new();
    b.id(15);
    for (i, city) in CITIES.iter().enumerate() {
        b.try_query(
            format!("q{}", i),
            Query::from("users")
                .where_eq("city", *city)
                .with_scope(bench_scope::resolver(scope)),
        )
        .expect("multi read build");
    }
    b.build()
}

// --------------------------------------------------------------------------
// Sweep constants
// --------------------------------------------------------------------------

// Capped at 2_000 (was 10_000): the harness now owns iteration count
// externally, so a single call should stay a small, cheap "unit" (target
// ≲10ms) rather than a multi-hundred-ms operation on its own — a large-N
// no-index scan at 10_000 records cost 60-150ms per single call, which
// piles up fast across dozens of size-swept workloads in one bench binary.
pub(super) const SIZES: &[usize] = &[100, 1_000, 2_000];
// A single bulk-insert call carrying N rows in ONE Batch/execute() request
// is a genuine feature to measure at realistic N — not an artificial
// per-op loop the harness's own repetition count already covers. Default
// sweep keeps /100 (~6ms/call, fast); /1000 (~25ms/call, over the fast-
// sweep budget but real bulk-throughput signal) is opt-in via
// BENCH_BULK_INSERT_SCALING=1 so it isn't lost, just not in the default
// fast path.
pub(super) fn bulk_counts() -> Vec<usize> {
    let mut counts = vec![100usize];
    let wide = std::env::var("BENCH_BULK_INSERT_SCALING")
        .map(|v| matches!(v.as_str(), "1" | "true" | "yes" | "on"))
        .unwrap_or(false);
    if wide {
        counts.push(1_000);
    }
    counts
}

/// Fixed single count for the fjall-backed bulk-insert variants below —
/// these are I/O-bound (every commit hits real disk), so scaling N
/// doesn't add a meaningful signal the way it does for the in-memory
/// variants above; kept at the smallest cell only.
#[cfg(feature = "fjall")]
pub(super) const BULK_COUNT: usize = 100;
