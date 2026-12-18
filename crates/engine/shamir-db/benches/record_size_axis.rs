//! Record value-size axis benchmarks.
//!
//! Existing benches all use narrow records (~20 fields of small values),
//! which leaves the behaviour of S.H.A.M.I.R. on records carrying real
//! blobs (article text, base64 images, serialised state) completely unmeasured.
//!
//! Three concrete questions this bench answers:
//!
//! 1. **Insert cost** vs value size — does cost scale linearly with bytes,
//!    or is there a step (mmap fault, msgpack chunking, allocator churn)?
//!    Migrated to `bench_scale_tool`: a fresh DB + unique key is required
//!    every iteration (inserting the same key twice would silently become
//!    an update), so this uses `bench_batched_async` — only the `execute`
//!    call is timed.
//!
//! 2. **Read cost** vs value size — same axis, fetching one record by key.
//!    Setup (one seeded record) is shared across every iteration — a read
//!    never mutates state — so this uses `bench_async`.
//!
//! 3. **De-intern cost** (`ShamirDb::decode_record_value_query_value`) on
//!    large records. This path backs the subscription bridge. The existing
//!    `decode_record_value_query_value` bench in `shamir-server` only covers
//!    5- and 20-field narrow records. Question: does a single 100KB
//!    string field stay O(1) at the interner level (one key, one big
//!    value), and how does that compare to a 10KB object spread across
//!    ~50 fields (many interner lookups)? Setup (captured changefeed
//!    bytes) is shared across iterations — `bench_async`.
//!
//! Methodology notes:
//!   * In-memory backend — removes disk variance; we want the engine /
//!     msgpack / interner curve, not fsync noise.
//!   * Deterministic value content (`"x".repeat(N)`) so msgpack length
//!     prefixes and allocator behaviour are reproducible run-to-run.
//!
//! Run:
//!   cargo bench -p shamir-db --bench record_size_axis

use std::hint::black_box;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;

include!("bench_allocator.rs");

use bench_scale_tool::Harness;

#[path = "engine_perf/scope_util.rs"]
mod scope_util;
use tokio::time::timeout;

use shamir_db::engine::repo::{BoxRepoFactory, RepoConfig};
use shamir_db::engine::table::TableConfig;
use shamir_db::ShamirDb;

use shamir_engine::ChangeOp;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::filter as f;
use shamir_query_builder::query::Query;
use shamir_query_builder::write;

const DB: &str = "bench";
const REPO: &str = "main";
const TABLE: &str = "blobs";

/// Sizes for the single-string-field variants. This axis exists to show
/// how insert/read cost scales with record size (1kb → 1mb) — a genuine
/// structural comparison, not an artificial per-op loop the harness's own
/// repetition count already covers. Default sweep keeps 1kb only (insert
/// ~3ms, read ~0.05ms); 10kb/100kb/1mb (1mb insert costs ~17ms/call, over
/// the fast-sweep budget) are opt-in via BENCH_RECORD_SIZE_SCALING=1 so
/// the size-scaling signal isn't lost, just not in the default fast path.
fn sizes() -> &'static [(usize, &'static str)] {
    let wide = std::env::var("BENCH_RECORD_SIZE_SCALING")
        .map(|v| matches!(v.as_str(), "1" | "true" | "yes" | "on"))
        .unwrap_or(false);
    if wide {
        &[
            (1_024, "1kb"),
            (10 * 1_024, "10kb"),
            (100 * 1_024, "100kb"),
            (1_024 * 1_024, "1mb"),
        ]
    } else {
        &[(1_024, "1kb")]
    }
}

/// Fresh in-memory ShamirDb with one repo + one table named `TABLE`.
async fn fresh_db() -> Arc<ShamirDb> {
    let shamir = Arc::new(ShamirDb::init_memory().await.expect("init"));
    shamir.create_db(DB).await.expect("create_db");
    let cfg = RepoConfig::new(REPO, BoxRepoFactory::in_memory()).add_table(TableConfig::new(TABLE));
    shamir.add_repo(DB, cfg).await.expect("add_repo");
    shamir
}

/// One record carrying a single big `data` string of the given length.
fn one_big_row(id: &str, size: usize) -> shamir_query_builder::write::Doc {
    shamir_query_builder::doc! {
        "id" => id,
        "data" => "x".repeat(size),
    }
}

/// ~`size` byte object split across ~50 string fields — exercises the
/// interner path (many distinct keys) at a comparable total payload.
fn one_wide_row(id: &str, total_size: usize) -> shamir_query_builder::write::Doc {
    const N_FIELDS: usize = 50;
    let per_field = total_size / N_FIELDS;
    let chunk = "x".repeat(per_field);
    let mut d = shamir_query_builder::write::doc()
        .set("id", id)
        .expect("id set");
    for i in 0..N_FIELDS {
        d = d
            .set(format!("f{i:02}"), chunk.as_str())
            .expect("field set");
    }
    d
}

/// Acquire the wire scope for a fresh fixture db (the bench's field set,
/// plus every `fNN` spelling the wide-row generator may use).
async fn bench_scope(
    shamir: &ShamirDb,
) -> (
    std::rc::Rc<dyn shamir_query_builder::dict::FieldResolver>,
    shamir_query_types::read::ScopeTable,
) {
    let mut fields: Vec<&str> = vec!["id", "data"];
    fields.extend((0..50).map(|i| LEAKY_F_FIELDS[i]));
    scope_util::acquire(shamir, DB, REPO, &fields).await
}

/// &'static spellings so `bench_scope` can build a `&[&str]` field list.
const LEAKY_F_FIELDS: [&str; 50] = [
    "f00", "f01", "f02", "f03", "f04", "f05", "f06", "f07", "f08", "f09", "f10", "f11", "f12",
    "f13", "f14", "f15", "f16", "f17", "f18", "f19", "f20", "f21", "f22", "f23", "f24", "f25",
    "f26", "f27", "f28", "f29", "f30", "f31", "f32", "f33", "f34", "f35", "f36", "f37", "f38",
    "f39", "f40", "f41", "f42", "f43", "f44", "f45", "f46", "f47", "f48", "f49",
];

/// Insert one record carrying the given Doc, tap the changefeed
/// before the insert, return the Put change's value bytes.
async fn capture_change_bytes(
    row: shamir_query_builder::write::Doc,
    resolver: &dyn shamir_query_builder::dict::FieldResolver,
    scope: &shamir_query_types::read::ScopeTable,
) -> (Arc<ShamirDb>, Bytes) {
    let shamir = fresh_db().await;
    let mut rx = shamir
        .subscribe_changelog(DB, REPO)
        .await
        .unwrap()
        .expect("subscribe_changelog");

    let mut bch = Batch::new();
    bch.id(1)
        .try_insert("ins", write::insert(TABLE).row(row), resolver)
        .expect("capture insert build");
    bch.scopes([scope.clone()]);
    shamir.execute(DB, &bch.build()).await.unwrap();

    let evt = timeout(Duration::from_secs(5), rx.recv())
        .await
        .expect("changefeed recv timeout")
        .expect("changefeed broadcast closed");
    let value_bytes = evt
        .changes
        .iter()
        .find_map(|c| {
            if matches!(c.op, ChangeOp::Put) {
                c.value.clone()
            } else {
                None
            }
        })
        .expect("no Put change in event");
    (shamir, value_bytes)
}

fn main() {
    let mut h = Harness::new("record_size_axis", env!("CARGO_MANIFEST_DIR"));
    let rt = tokio::runtime::Runtime::new().unwrap();

    // ── Group 1: insert_by_size ─────────────────────────────────────────
    // Fresh DB + unique key required every iteration — `bench_batched_async`.
    for &(size, label) in sizes() {
        let id = format!("insert_by_size/value_{label}");
        let counter = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
        h.bench_batched_async(
            &id,
            move || async move { fresh_db().await },
            move |shamir| {
                let counter = Arc::clone(&counter);
                async move {
                    let i = counter.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    let payload = "x".repeat(size);
                    let key = format!("k{i:010}");
                    let req = {
                        let (resolver, scope) = bench_scope(&shamir).await;
                        let mut bch = Batch::new();
                        bch.id(1)
                            .try_insert(
                                "ins",
                                write::insert(TABLE).row(shamir_query_builder::doc! {
                                    "id" => key.as_str(),
                                    "data" => payload.as_str(),
                                }),
                                resolver.as_ref(),
                            )
                            .expect("insert build");
                        bch.scopes([scope]);
                        bch.build()
                    };
                    let r = shamir.execute(DB, &req).await.unwrap();
                    black_box(r);
                }
            },
        );
    }

    // ── Group 2: read_by_size ───────────────────────────────────────────
    // Setup (one seeded record) shared across iterations — `bench_async`.
    for &(size, label) in sizes() {
        let key = format!("k_{label}");
        let (shamir, id_filter, resolver) = rt.block_on(async {
            let s = fresh_db().await;
            let (resolver, scope) = bench_scope(&s).await;
            let id_filter = f::eq(resolver.as_ref(), "id", key.clone()).expect("id filter");
            let mut bch = Batch::new();
            bch.id(1)
                .try_insert(
                    "ins",
                    write::insert(TABLE).row(one_big_row(&key, size)),
                    resolver.as_ref(),
                )
                .expect("seed build");
            bch.scopes([scope]);
            s.execute(DB, &bch.build()).await.unwrap();
            (s, id_filter, resolver)
        });
        let id = format!("read_by_size/value_{label}");
        h.bench_async(&id, move || {
            let shamir = Arc::clone(&shamir);
            let id_filter = id_filter.clone();
            let resolver = std::rc::Rc::clone(&resolver);
            async move {
                let mut bch = Batch::new();
                bch.id(1)
                    .try_query(
                        "r",
                        Query::from(TABLE)
                            .where_(id_filter)
                            .limit(1)
                            .with_scope(resolver),
                    )
                    .expect("read build");
                let req = bch.build();
                let r = shamir.execute(DB, &req).await.unwrap();
                black_box(r);
            }
        });
    }

    // ── Group 3: decode_record_value_qv_large — subscription bridge de-intern ──

    // Scenario A: one big string field, 10KB.
    let (db_a, bytes_a) = rt.block_on(async {
        let shamir = fresh_db().await;
        let (resolver, scope) = bench_scope(&shamir).await;
        drop(shamir);
        capture_change_bytes(one_big_row("k", 10 * 1_024), resolver.as_ref(), &scope).await
    });
    h.bench_async("decode_record_value_qv_large/string_10kb", move || {
        let db = Arc::clone(&db_a);
        let bytes = bytes_a.clone();
        async move {
            let v = db
                .decode_record_value_query_value(
                    black_box(DB),
                    black_box(REPO),
                    black_box(TABLE),
                    black_box(&bytes),
                )
                .await;
            black_box(v);
        }
    });

    // Scenario B: one big string field, 100KB.
    let (db_b, bytes_b) = rt.block_on(async {
        let shamir = fresh_db().await;
        let (resolver, scope) = bench_scope(&shamir).await;
        drop(shamir);
        capture_change_bytes(one_big_row("k", 100 * 1_024), resolver.as_ref(), &scope).await
    });
    h.bench_async("decode_record_value_qv_large/string_100kb", move || {
        let db = Arc::clone(&db_b);
        let bytes = bytes_b.clone();
        async move {
            let v = db
                .decode_record_value_query_value(
                    black_box(DB),
                    black_box(REPO),
                    black_box(TABLE),
                    black_box(&bytes),
                )
                .await;
            black_box(v);
        }
    });

    // Scenario C: ~10KB total spread across ~50 fields — distinct
    // interner pressure (many string-key lookups vs one big value).
    let (db_c, bytes_c) = rt.block_on(async {
        let shamir = fresh_db().await;
        let (resolver, scope) = bench_scope(&shamir).await;
        drop(shamir);
        capture_change_bytes(one_wide_row("k", 10 * 1_024), resolver.as_ref(), &scope).await
    });
    h.bench_async(
        "decode_record_value_qv_large/nested_object_10kb",
        move || {
            let db = Arc::clone(&db_c);
            let bytes = bytes_c.clone();
            async move {
                let v = db
                    .decode_record_value_query_value(
                        black_box(DB),
                        black_box(REPO),
                        black_box(TABLE),
                        black_box(&bytes),
                    )
                    .await;
                black_box(v);
            }
        },
    );

    h.run();
}
