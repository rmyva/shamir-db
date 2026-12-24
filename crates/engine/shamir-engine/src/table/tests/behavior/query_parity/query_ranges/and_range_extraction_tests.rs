//! Correctness fuzz: AND-range extraction must produce byte-identical
//! results compared to full-scan reference.
//!
//! Phase 2.4 — `try_plan_and_range_index_scan` extracts a range predicate
//! from an AND filter, uses the sorted index for the range scan, and
//! applies remaining conjuncts as a residual filter. This test generates
//! randomized AND queries and asserts result-set identity with the
//! full-scan (no-index) baseline.

use crate::db_instance::db_instance::DbInstance;
use crate::query::filter::eval_context::FilterContext;
use crate::query::read::ReadQuery;
use crate::repo::RepoConfig;
use crate::table::TableConfig;
use shamir_engine_repo::repo_types::BoxRepoFactory;
use shamir_engine_table::test_support::schema_test_helpers::query_value_to_inner_tracked;
use shamir_query_builder::filter::{and, eq, gte, lte};
use shamir_query_builder::write::field_dictionary::{FieldResolver, LocalFieldDictionary};
use shamir_query_builder::Query;
use shamir_query_types::filter::Filter;
use shamir_query_types::read::FieldId;
use shamir_types::types::common::new_map;
use shamir_types::types::value::QueryValue;

/// Deterministic PRNG (xorshift64) — no external dep, reproducible.
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed)
    }
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    fn next_i64(&mut self, lo: i64, hi: i64) -> i64 {
        lo + (self.next() % (hi - lo + 1) as u64) as i64
    }
}

/// `base`, moved by `SHAMIR_PROP_SEED` when the nightly run sets it. Printed,
/// so a failure names the inputs that made it.
fn seed(base: u64) -> u64 {
    let seed = match std::env::var("SHAMIR_PROP_SEED") {
        Ok(run) => {
            let run: u64 = run.parse().expect("SHAMIR_PROP_SEED is a number");
            (base ^ run.wrapping_mul(0x9E37_79B9_7F4A_7C15)).max(1)
        }
        Err(_) => base,
    };
    eprintln!("property seed: {seed:#x} (base {base:#x})");
    seed
}

/// One randomized AND query's predicate parameters.
#[derive(Clone, Copy)]
struct TrialSpec {
    lo: i64,
    hi: i64,
    name: Option<&'static str>,
    color: Option<&'static str>,
    rank: Option<i64>,
}

/// Create two identical tables (one with sorted index, one without) and
/// populate with `n` random records plus one guaranteed witness row per trial
/// having fields `x` (int), `name` (str), `color` (str), `rank` (int).
async fn setup_pair(
    n: usize,
    trials: &[TrialSpec],
) -> (crate::table::TableManager, crate::table::TableManager) {
    let repo_config_idx = RepoConfig {
        name: "indexed".to_string(),
        factory: BoxRepoFactory::in_memory(),
        tables: vec![TableConfig::new("data")],
    };
    let repo_config_ref = RepoConfig {
        name: "reference".to_string(),
        factory: BoxRepoFactory::in_memory(),
        tables: vec![TableConfig::new("data")],
    };
    let db = DbInstance::with_repos(vec![repo_config_idx, repo_config_ref])
        .await
        .unwrap();
    let tbl_idx = db.get_table("indexed", "data").await.unwrap();
    let tbl_ref = db.get_table("reference", "data").await.unwrap();

    let names = ["alice", "bob", "charlie", "dave"];
    let colors = ["red", "green", "blue"];

    let mut rng = Rng::new(seed(42));

    for _ in 0..n {
        let x = rng.next_i64(0, 200);
        let name = names[(rng.next() % names.len() as u64) as usize];
        let color = colors[(rng.next() % colors.len() as u64) as usize];
        let rank = rng.next_i64(0, 10);

        let mut map = new_map();
        map.insert("x".to_string(), QueryValue::Int(x));
        map.insert("name".to_string(), QueryValue::Str(name.into()));
        map.insert("color".to_string(), QueryValue::Str(color.into()));
        map.insert("rank".to_string(), QueryValue::Int(rank));
        let val = QueryValue::Map(map);

        // Insert into both tables (same data, same order => same record_ids).
        for tbl in [&tbl_idx, &tbl_ref] {
            let interner = tbl.interner().get().await.unwrap();
            let (inner, new_keys) = query_value_to_inner_tracked(&val, interner).unwrap();
            if !new_keys.is_empty() {
                tbl.interner().save_new_keys(&new_keys).await.unwrap();
            }
            tbl.insert(&inner).await.unwrap();
        }
    }

    // One witness row per trial: x = lo lies inside [lo, hi] and the equality
    // conjuncts use the trial's exact parameter values (an unconstrained field
    // takes any value). This keeps every conjunction nonempty deterministically
    // without constraining the randomized population itself.
    for trial in trials {
        let mut map = new_map();
        map.insert("x".to_string(), QueryValue::Int(trial.lo));
        map.insert(
            "name".to_string(),
            QueryValue::Str(trial.name.unwrap_or(names[0]).into()),
        );
        map.insert(
            "color".to_string(),
            QueryValue::Str(trial.color.unwrap_or(colors[0]).into()),
        );
        map.insert("rank".to_string(), QueryValue::Int(trial.rank.unwrap_or(0)));
        let val = QueryValue::Map(map);
        for tbl in [&tbl_idx, &tbl_ref] {
            let interner = tbl.interner().get().await.unwrap();
            let (inner, new_keys) = query_value_to_inner_tracked(&val, interner).unwrap();
            if !new_keys.is_empty() {
                tbl.interner().save_new_keys(&new_keys).await.unwrap();
            }
            tbl.insert(&inner).await.unwrap();
        }
    }

    // Create sorted index on `x` ONLY on the indexed table.
    tbl_idx
        .create_sorted_index("x_sorted", &["x"])
        .await
        .unwrap();

    (tbl_idx, tbl_ref)
}

/// Builder scope over the fixture dictionary (`x`, `name`, `color`, `rank`),
/// resolved from the table's actual interner ids (FK1).
async fn scope(tbl: &crate::table::TableManager) -> std::rc::Rc<dyn FieldResolver> {
    let interner = tbl.interner().get().await.unwrap();
    let pairs: Vec<(&str, FieldId)> = ["x", "name", "color", "rank"]
        .iter()
        .map(|name| {
            (
                *name,
                FieldId::new(interner.get_ind(name).expect("fixture field interned").id())
                    .expect("nonzero id"),
            )
        })
        .collect();
    std::rc::Rc::new(LocalFieldDictionary::from_pairs(pairs).unwrap())
}

/// Extract the `x` field (i64) from every record, sort, and return.
///
/// Refuses to silently drop rows: every nonempty query record must yield
/// exactly one `x` value — a `filter_map` here would let a shape change
/// (rows losing their `x` field) shrink BOTH sides to empty and compare
/// equal vacuously.
fn sorted_x_values(result: &crate::query::read::QueryResult) -> Vec<i64> {
    let mut xs: Vec<i64> = result
        .records
        .iter()
        .map(|r| {
            r.get_value_i64("x")
                .unwrap_or_else(|| panic!("every record must carry an 'x' field, got {r:?}"))
        })
        .collect();
    xs.sort();
    xs
}

/// 50 randomized AND queries (range on x + 0-3 equality predicates on
/// other fields). Results from the indexed table (which hits
/// `try_plan_and_range_index_scan`) must be identical to the reference
/// table (full scan).
#[tokio::test]
async fn and_range_extraction_byte_identical_full_scan() {
    let names = ["alice", "bob", "charlie", "dave"];
    let colors = ["red", "green", "blue"];

    let mut rng = Rng::new(seed(0xDEAD_BEEF));
    let mut trials = Vec::with_capacity(50);
    for _ in 0..50 {
        // Random range bounds on x.
        let lo = rng.next_i64(0, 150);
        let hi = rng.next_i64(lo, 200);

        // Draw the predicate parameters first (identical for both tables).
        let n_eq = (rng.next() % 4) as usize;
        let name = if n_eq >= 1 {
            Some(names[(rng.next() % names.len() as u64) as usize])
        } else {
            None
        };
        let color = if n_eq >= 2 {
            Some(colors[(rng.next() % colors.len() as u64) as usize])
        } else {
            None
        };
        let rank = if n_eq >= 3 {
            Some(rng.next_i64(0, 10))
        } else {
            None
        };
        trials.push(TrialSpec {
            lo,
            hi,
            name,
            color,
            rank,
        });
    }

    let (tbl_idx, tbl_ref) = setup_pair(1000, &trials).await;
    let scope_idx = scope(&tbl_idx).await;
    let scope_ref = scope(&tbl_ref).await;

    for (trial, spec) in trials.iter().enumerate() {
        let lo = spec.lo;
        let hi = spec.hi;
        let name = spec.name;
        let color = spec.color;
        let rank = spec.rank;

        // Lower the same predicate set through each table's dictionary scope.
        let lower = |s: std::rc::Rc<dyn FieldResolver>| -> Filter {
            let mut preds = vec![
                gte(s.as_ref(), "x", lo).unwrap(),
                lte(s.as_ref(), "x", hi).unwrap(),
            ];
            if let Some(name) = name {
                preds.push(eq(s.as_ref(), "name", name).unwrap());
            }
            if let Some(color) = color {
                preds.push(eq(s.as_ref(), "color", color).unwrap());
            }
            if let Some(rank) = rank {
                preds.push(eq(s.as_ref(), "rank", rank).unwrap());
            }
            and(preds)
        };

        let q_idx: ReadQuery = Query::from("data")
            .with_scope(scope_idx.clone())
            .where_(lower(scope_idx.clone()))
            .build()
            .expect("query lowers through scope");
        let q_ref: ReadQuery = Query::from("data")
            .with_scope(scope_ref.clone())
            .where_(lower(scope_ref.clone()))
            .build()
            .expect("query lowers through scope");

        let interner_idx = tbl_idx.interner().get().await.unwrap();
        let refs_idx: shamir_types::types::common::TMap<
            shamir_query_types::read::OpSlot,
            shamir_query_types::read::QueryResult,
        > = new_map();
        let ctx_idx = FilterContext::new(interner_idx, &refs_idx);

        let interner_ref = tbl_ref.interner().get().await.unwrap();
        let refs_ref: shamir_types::types::common::TMap<
            shamir_query_types::read::OpSlot,
            shamir_query_types::read::QueryResult,
        > = new_map();
        let ctx_ref = FilterContext::new(interner_ref, &refs_ref);

        let res_idx = tbl_idx.read(&q_idx, &ctx_idx).await.unwrap();
        let res_ref = tbl_ref.read(&q_ref, &ctx_ref).await.unwrap();

        let xs_idx = sorted_x_values(&res_idx);
        let xs_ref = sorted_x_values(&res_ref);

        assert_eq!(
            res_idx.records.len(),
            res_ref.records.len(),
            "trial {trial}: count mismatch (indexed={}, reference={})",
            res_idx.records.len(),
            res_ref.records.len()
        );

        assert_eq!(xs_idx, xs_ref, "trial {trial}: x-value sets diverge");

        // The extraction must have one value per nonempty query record —
        // two EMPTY extractions must never compare equal vacuously: every
        // trial's range [lo, hi] intersects the fixture's populated `x`
        // domain (0..=200), so both sides must be nonempty.
        assert_eq!(
            xs_idx.len(),
            res_idx.records.len(),
            "trial {trial}: extracted x values must be 1:1 with records"
        );
        assert!(
            !xs_idx.is_empty(),
            "trial {trial}: range [{lo}, {hi}] must match at least one row in the \
             populated fixture (empty-vs-empty would prove nothing)"
        );
        // The actual range result must honor the extracted bounds.
        assert!(
            xs_idx.first().is_some_and(|&x| x >= lo) && xs_idx.last().is_some_and(|&x| x <= hi),
            "trial {trial}: returned x values must lie inside the queried range \
             [{lo}, {hi}] (min={:?}, max={:?})",
            xs_idx.first(),
            xs_idx.last()
        );

        // The indexed side must really use the sorted index, or this compares
        // a scan with a scan.
        let stats = res_idx
            .stats
            .as_ref()
            .unwrap_or_else(|| panic!("trial {trial}: indexed read must report stats"));
        let used = stats.index_used.as_deref().unwrap_or("");
        assert!(
            used.contains("sorted_idx_"),
            "trial {trial}: expected sorted_idx usage, got {used:?}"
        );
    }
}
