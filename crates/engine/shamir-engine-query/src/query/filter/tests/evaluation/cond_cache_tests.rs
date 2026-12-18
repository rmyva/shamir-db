//! Test coverage for `CondCache`'s cache-hit path (#665 — #643 gap).
//!
//! #643 added a cache (`CondCache`) mapping a `$cond`'s
//! `condition: Box<Filter>` to its pre-compiled `FilterNode`, so
//! `resolve_filter_query`'s `FilterValue::Cond` arm can reuse a compiled
//! node across many records instead of recompiling `cond.condition` on
//! every row. Before this file, ZERO test exercised any of
//! `prescan_cond_cache`, `cond_cache_get`, or — most importantly — the
//! actual cache-HIT branch inside `resolve_filter_query` (`Some(node) =>
//! node.matches(record, ctx)`). This is exactly the class of gap a
//! performance optimization can hide: the cache could silently freeze a
//! `$cond`'s answer to whichever record happened to populate it, and
//! nothing would catch it, because nothing exercised the hit path at all.
//!
//! Plan-local cache slots avoid allocating a formatted AST key on hits.
//!
//! Part A (tests 1-4): direct unit tests for `prescan_cond_cache` /
//! `cond_cache_get` plan-slot behavior.
//! Part B (tests 5-7): the decisive tests proving the cache-HIT path
//! re-evaluates `node.matches(record, ctx)` per call rather than baking in
//! a frozen answer at cache-population time.

use crate::query::filter::tests::eval_tests::shared::helpers::id_path;
use shamir_types::core::interner::Interner;
use shamir_types::types::common::new_map;
use shamir_types::types::value::{InnerValue, QueryValue};

use crate::query::filter::cond_cache::{cond_cache_get, prescan_cond_cache, CondCache};
use crate::query::filter::eval::resolve_filter_query;
use crate::query::filter::eval_context::FilterContext;
use crate::query::filter::{Cond, Filter, FilterExpr, FilterValue, FnCall};
use crate::query::read::QueryResult;
use shamir_query_types::read::{FieldTarget, OpSlot};
use shamir_types::types::common::TMap;

fn empty_refs() -> TMap<OpSlot, QueryResult> {
    new_map()
}

/// Build a record `{score: <score>}` with `score` interned.
fn make_score_record(interner: &Interner, score: i64) -> InnerValue {
    let mut map = new_map();
    let k_score = interner.touch_ind("score").unwrap().into_key();
    map.insert(k_score, InnerValue::Int(score));
    InnerValue::Map(map)
}

/// A `$cond` testing `score > 50 ? "high" : "low"`.
fn make_score_cond(interner: &Interner) -> Cond {
    Cond::new(
        Filter::Gt {
            field: FieldTarget::Source(id_path(interner, &["score"])),
            value: FilterValue::Int(50),
        },
        FilterValue::String("high".to_string()),
        FilterValue::String("low".to_string()),
    )
}

// ---------------------------------------------------------------------
// Part A — direct unit tests for prescan_cond_cache / cond_cache_get
// ---------------------------------------------------------------------

/// Test 1: `prescan_cond_cache` populates the cache for the simplest possible
/// `$cond` — a trivial `IsNotNull` condition, no record evaluation needed.
#[test]
fn prescan_populates_simple_cond() {
    let interner = Interner::new();
    let cond = Cond::new(
        Filter::IsNotNull {
            field: FieldTarget::Source(id_path(&interner, &["x"])),
        },
        FilterValue::Bool(true),
        FilterValue::Bool(false),
    );
    let fv = FilterValue::Cond {
        cond: Box::new(cond),
    };

    let mut cache = CondCache::new();
    prescan_cond_cache(&fv, &interner, &mut cache);

    // Destructure the SAME owned tree the cache was built from and look up
    // via its content-derived key. See `CondCache`'s doc comment.
    let inner_cond = as_cond(&fv);
    assert!(
        cond_cache_get(&cache, &inner_cond.condition).is_some(),
        "prescan_cond_cache must populate the cache for the Cond's condition"
    );
}

/// Test 2 (group 13 Defect 2 regression): two INDEPENDENT `Cond`s with
/// IDENTICAL content (distinct `Box<Filter>` allocations, distinct
/// addresses) now correctly HIT — the key is derived from content, not
/// address. This is the direct proof that the fix closes the address-reuse
/// hazard: under the OLD pointer-identity design, a `Filter` tree dropped
/// and a semantically identical (or different) tree reallocated at the same
/// freed address could never be told apart from "genuinely the same tree"
/// by the cache; now, content alone decides — a dropped tree's freed
/// address is irrelevant to whatever gets cached against a NEW tree
/// allocated there.
#[test]
fn cond_cache_get_hits_structurally_identical_condition_from_a_different_allocation() {
    let interner = Interner::new();
    let first = make_score_cond(&interner);
    let second = make_score_cond(&interner); // identical content, DIFFERENT allocation

    let fv_first = FilterValue::Cond {
        cond: Box::new(first),
    };

    let mut cache = CondCache::new();
    prescan_cond_cache(&fv_first, &interner, &mut cache);

    // `second` was never itself prescanned, but its content is identical to
    // `fv_first`'s condition — content-keying makes this a HIT.
    assert!(
        cond_cache_get(&cache, &second.condition).is_some(),
        "cond_cache_get must HIT for a condition with IDENTICAL content, even \
         from an entirely separate allocation — the key is derived from \
         content, not address"
    );
}

/// Test 2b (Defect 2, the negative case): a genuinely DIFFERENT condition
/// (different field/threshold) that was never prescanned must still miss —
/// content-keying doesn't mean "always hit", it means the address is
/// irrelevant to the (correct) hit/miss decision.
#[test]
fn cond_cache_get_misses_a_genuinely_different_condition() {
    let interner = Interner::new();
    let first = make_score_cond(&interner); // score > 50

    let fv_first = FilterValue::Cond {
        cond: Box::new(first),
    };

    let mut cache = CondCache::new();
    prescan_cond_cache(&fv_first, &interner, &mut cache);

    let different = Cond::new(
        Filter::Lt {
            field: FieldTarget::Source(id_path(&interner, &["age"])),
            value: FilterValue::Int(18),
        },
        FilterValue::String("minor".to_string()),
        FilterValue::String("adult".to_string()),
    );

    assert!(
        cond_cache_get(&cache, &different.condition).is_none(),
        "cond_cache_get must miss for a genuinely different condition that \
         was never prescanned"
    );
}

/// Test 2c (Defect 2, drop-and-reallocate): the FIRST `Filter` tree is
/// fully dropped (its `Box<Filter>` freed) before a SECOND, semantically
/// DIFFERENT tree is built and looked up. This is the literal scenario the
/// review flagged: if the allocator happened to reuse the freed address for
/// the new tree, a pointer-keyed cache could have silently served the
/// FIRST tree's stale compiled predicate for the SECOND tree's condition.
/// This test cannot force real address reuse portably, but it doesn't need
/// to: the content-derived key makes the allocator's behavior irrelevant —
/// the assertion holds regardless of where either tree happens to live.
#[test]
fn cond_cache_never_collides_across_dropped_and_reallocated_trees() {
    let interner = Interner::new();
    let mut cache = CondCache::new();

    {
        let first = make_score_cond(&interner); // score > 50
        let fv_first = FilterValue::Cond {
            cond: Box::new(first),
        };
        prescan_cond_cache(&fv_first, &interner, &mut cache);
        assert_eq!(cache.len(), 1);
    } // fv_first (and its Box<Filter>) is dropped here — allocation freed.

    let different = Cond::new(
        Filter::Lt {
            field: FieldTarget::Source(id_path(&interner, &["age"])),
            value: FilterValue::Int(18),
        },
        FilterValue::String("minor".to_string()),
        FilterValue::String("adult".to_string()),
    );

    assert!(
        cond_cache_get(&cache, &different.condition).is_none(),
        "a genuinely different condition must MISS even if its allocation \
         happens to reuse a freed address — content, not address, decides \
         the cache key"
    );
}

/// Extract the innermost nested `Cond`'s `condition` reference back out of a
/// `FilterValue::Cond` wrapper, for `cond_cache_get` lookup after prescan.
/// Just destructures the same owned tree the cache was built from.
fn as_cond(fv: &FilterValue) -> &Cond {
    match fv {
        FilterValue::Cond { cond } => cond,
        _ => panic!("expected FilterValue::Cond"),
    }
}

/// Test 3: `prescan_cond_cache` recurses into every documented shape that can
/// embed a nested `$cond`. Table-driven: each case nests a `$cond` at a
/// distinct position and asserts the nested Cond's condition IS found via
/// `cond_cache_get` after a single prescan of the outer tree.
#[test]
fn prescan_recurses_into_all_documented_shapes() {
    let interner = Interner::new();

    // Case 1: inside FilterValue::Array (an array element is a Cond).
    {
        let nested_fv = FilterValue::Cond {
            cond: Box::new(make_score_cond(&interner)),
        };
        let fv = FilterValue::Array(vec![FilterValue::Int(1), nested_fv]);
        let mut cache = CondCache::new();
        prescan_cond_cache(&fv, &interner, &mut cache);
        let FilterValue::Array(items) = &fv else {
            unreachable!()
        };
        assert!(
            cond_cache_get(&cache, &as_cond(&items[1]).condition).is_some(),
            "Array element Cond must be prescanned"
        );
    }

    // Case 2: inside FilterValue::FnCall's args.
    {
        let nested_fv = FilterValue::Cond {
            cond: Box::new(make_score_cond(&interner)),
        };
        let fv = FilterValue::FnCall {
            call: FnCall::complex("strings/upper", vec![nested_fv]),
        };
        let mut cache = CondCache::new();
        prescan_cond_cache(&fv, &interner, &mut cache);
        let FilterValue::FnCall { call } = &fv else {
            unreachable!()
        };
        assert!(
            cond_cache_get(&cache, &as_cond(&call.args()[0]).condition).is_some(),
            "FnCall arg Cond must be prescanned"
        );
    }

    // Case 3: inside FilterValue::Expr's args.
    {
        let nested_fv = FilterValue::Cond {
            cond: Box::new(make_score_cond(&interner)),
        };
        let fv = FilterValue::Expr {
            expr: FilterExpr::add(vec![FilterValue::Int(1), nested_fv]),
        };
        let mut cache = CondCache::new();
        prescan_cond_cache(&fv, &interner, &mut cache);
        let FilterValue::Expr { expr } = &fv else {
            unreachable!()
        };
        assert!(
            cond_cache_get(&cache, &as_cond(&expr.args[1]).condition).is_some(),
            "Expr arg Cond must be prescanned"
        );
    }

    // Case 4: inside a Cond's OWN `then` branch (a $cond whose then is
    // itself another $cond).
    {
        let inner_fv = FilterValue::Cond {
            cond: Box::new(make_score_cond(&interner)),
        };
        let outer = Cond::new(
            Filter::IsNotNull {
                field: FieldTarget::Source(id_path(&interner, &["x"])),
            },
            inner_fv,
            FilterValue::String("else".to_string()),
        );
        let fv = FilterValue::Cond {
            cond: Box::new(outer),
        };
        let mut cache = CondCache::new();
        prescan_cond_cache(&fv, &interner, &mut cache);
        let outer_cond = as_cond(&fv);
        assert!(
            cond_cache_get(&cache, &as_cond(&outer_cond.then).condition).is_some(),
            "Cond's own `then` branch nested Cond must be prescanned"
        );
    }

    // Case 5: inside a Cond's OWN `or_else` branch.
    {
        let inner_fv = FilterValue::Cond {
            cond: Box::new(make_score_cond(&interner)),
        };
        let outer = Cond::new(
            Filter::IsNotNull {
                field: FieldTarget::Source(id_path(&interner, &["x"])),
            },
            FilterValue::String("then".to_string()),
            inner_fv,
        );
        let fv = FilterValue::Cond {
            cond: Box::new(outer),
        };
        let mut cache = CondCache::new();
        prescan_cond_cache(&fv, &interner, &mut cache);
        let outer_cond = as_cond(&fv);
        assert!(
            cond_cache_get(&cache, &as_cond(&outer_cond.or_else).condition).is_some(),
            "Cond's own `or_else` branch nested Cond must be prescanned"
        );
    }

    // Case 6: inside the condition Filter itself, at an embedded FilterValue
    // operand — Filter::Eq { value: <nested Cond as FilterValue> } as the
    // OUTER Cond's condition. Exercises prescan_filter's walk.
    {
        let inner_fv = FilterValue::Cond {
            cond: Box::new(make_score_cond(&interner)),
        };
        let outer = Cond::new(
            Filter::Eq {
                field: FieldTarget::Source(id_path(&interner, &["x"])),
                value: inner_fv,
            },
            FilterValue::String("then".to_string()),
            FilterValue::String("else".to_string()),
        );
        let fv = FilterValue::Cond {
            cond: Box::new(outer),
        };
        let mut cache = CondCache::new();
        prescan_cond_cache(&fv, &interner, &mut cache);
        let outer_cond = as_cond(&fv);
        let Filter::Eq { value, .. } = outer_cond.condition.as_ref() else {
            unreachable!()
        };
        assert!(
            cond_cache_get(&cache, &as_cond(value).condition).is_some(),
            "Cond embedded inside Filter::Eq's `value` operand must be prescanned \
             via prescan_filter"
        );
    }

    // Case 7: another prescan_filter arm — Filter::In { values: [<nested
    // Cond>], .. } — proves the walk isn't special-cased to just Eq.
    {
        let inner_fv = FilterValue::Cond {
            cond: Box::new(make_score_cond(&interner)),
        };
        let outer = Cond::new(
            Filter::In {
                field: FieldTarget::Source(id_path(&interner, &["x"])),
                values: vec![inner_fv],
            },
            FilterValue::String("then".to_string()),
            FilterValue::String("else".to_string()),
        );
        let fv = FilterValue::Cond {
            cond: Box::new(outer),
        };
        let mut cache = CondCache::new();
        prescan_cond_cache(&fv, &interner, &mut cache);
        let outer_cond = as_cond(&fv);
        let Filter::In { values, .. } = outer_cond.condition.as_ref() else {
            unreachable!()
        };
        assert!(
            cond_cache_get(&cache, &as_cond(&values[0]).condition).is_some(),
            "Cond embedded inside Filter::In's `values` operand must be prescanned \
             via prescan_filter"
        );
    }

    // Case 8: Filter::ValueCompare { left: <nested Cond>, .. } — yet another
    // prescan_filter arm.
    {
        let inner_fv = FilterValue::Cond {
            cond: Box::new(make_score_cond(&interner)),
        };
        let outer = Cond::new(
            Filter::ValueCompare {
                left: inner_fv,
                cmp: shamir_query_types::filter::ValueCompareOp::Eq,
                right: FilterValue::Int(1),
            },
            FilterValue::String("then".to_string()),
            FilterValue::String("else".to_string()),
        );
        let fv = FilterValue::Cond {
            cond: Box::new(outer),
        };
        let mut cache = CondCache::new();
        prescan_cond_cache(&fv, &interner, &mut cache);
        let outer_cond = as_cond(&fv);
        let Filter::ValueCompare { left, .. } = outer_cond.condition.as_ref() else {
            unreachable!()
        };
        assert!(
            cond_cache_get(&cache, &as_cond(left).condition).is_some(),
            "Cond embedded inside Filter::ValueCompare's `left` operand must be \
             prescanned via prescan_filter"
        );
    }
}

/// Test 4: Repeated `prescan_cond_cache` calls on the SAME `FilterValue` tree into
/// the SAME cache are idempotent: still exactly one entry for that
/// condition's content key, and `cond_cache_get` still resolves it correctly.
/// Guards the `or_insert_with` idempotency the doc comment implies but never
/// tests.
#[test]
fn repeated_prescan_of_same_condition_is_idempotent() {
    let interner = Interner::new();
    let cond = make_score_cond(&interner);
    let fv = FilterValue::Cond {
        cond: Box::new(cond),
    };

    let mut cache = CondCache::new();
    prescan_cond_cache(&fv, &interner, &mut cache);
    let len_after_first = cache.len();
    assert_eq!(len_after_first, 1);

    // Prescan the SAME tree again into the SAME cache.
    prescan_cond_cache(&fv, &interner, &mut cache);
    assert_eq!(
        cache.len(),
        len_after_first,
        "repeated prescan of the same condition must not grow the cache"
    );

    // The FilterValue::Cond { cond } destructures back out to inspect
    // the condition that was originally cached.
    let FilterValue::Cond { cond } = &fv else {
        unreachable!()
    };
    assert!(
        cond_cache_get(&cache, &cond.condition).is_some(),
        "cond_cache_get must still resolve the (idempotently re-cached) condition"
    );
}

// ---------------------------------------------------------------------
// Part B — the decisive tests: cache-HIT path produces correct,
// per-record results (not a frozen/stale answer).
// ---------------------------------------------------------------------

/// Test 5: THE decisive test: a SINGLE `$cond` (score > 50 ? "high" : "low"),
/// prescanned into a `CondCache` ONCE, evaluated via a `FilterContext` that
/// carries that cache (`with_cond_cache`) for TWO records with DIFFERING
/// `score` values straddling the threshold. If the cache-hit branch ever
/// regressed to freeze the FIRST record's answer (e.g. returning a stored
/// bool/QueryValue instead of calling `node.matches(record, ctx)` again),
/// the SECOND record's assertion below would fail — it would still see
/// "high" instead of "low". These two differing expected outputs are
/// load-bearing, not incidental.
#[test]
fn cached_cond_evaluates_correctly_per_record_not_stale() {
    let interner = Interner::new();
    // `compile_filter`'s field-path resolution (`intern_field_path_compact`
    // → `Interner::get_ind`) is lookup-only — it never inserts. "score" must
    // already be interned before `prescan_cond_cache` compiles the
    // condition, or the field path fails to resolve and the compiled node
    // folds to `FilterNode::False` (always "low"), independent of any
    // record. Mirrors how production interning happens (write path interns
    // field names) before a query ever prescans/compiles a filter over them.
    interner.touch_ind("score").unwrap();

    let cond = make_score_cond(&interner);
    let fv = FilterValue::Cond {
        cond: Box::new(cond),
    };

    let mut cache = CondCache::new();
    prescan_cond_cache(&fv, &interner, &mut cache);

    let refs = empty_refs();
    let ctx = FilterContext::new(&interner, &refs).with_cond_cache(&cache);

    let record_high = make_score_record(&interner, 80);
    let record_low = make_score_record(&interner, 20);

    // First call populates nothing new (cache already built) but exercises
    // the hit path for score=80 (> 50 => "high").
    assert_eq!(
        resolve_filter_query(&fv, &record_high, &ctx),
        Some(QueryValue::Str("high".to_string())),
        "first record (score=80) must resolve to \"high\" via the cached FilterNode"
    );

    // SAME FilterValue, SAME cache, SAME ctx — but a DIFFERENT record
    // (score=20 <= 50 => "low"). If the cached FilterNode's `matches` were
    // not re-invoked per call (a frozen/stale-answer regression), this
    // would incorrectly still return "high".
    assert_eq!(
        resolve_filter_query(&fv, &record_low, &ctx),
        Some(QueryValue::Str("low".to_string())),
        "second record (score=20) must resolve to \"low\" via the SAME cached \
         FilterNode — proving it is genuinely re-evaluated per record, not frozen \
         to the first record's answer"
    );
}

/// Test 6: The SAME condition/records as test 5, but the `FilterContext` is built
/// WITHOUT `.with_cond_cache(..)` (the default, `cond_cache: None`) — the
/// SAME correct high/low results must come out via the `compile_filter`
/// fallback branch. Regression pairing: cache-populated and cache-absent
/// paths must agree.
#[test]
fn uncached_cond_still_resolves_correctly_via_fallback() {
    let interner = Interner::new();
    let cond = make_score_cond(&interner);
    let fv = FilterValue::Cond {
        cond: Box::new(cond),
    };

    let refs = empty_refs();
    // No .with_cond_cache(..) — ctx.cond_cache stays None (default).
    let ctx = FilterContext::new(&interner, &refs);

    let record_high = make_score_record(&interner, 80);
    let record_low = make_score_record(&interner, 20);

    assert_eq!(
        resolve_filter_query(&fv, &record_high, &ctx),
        Some(QueryValue::Str("high".to_string())),
        "uncached path: score=80 must resolve to \"high\""
    );
    assert_eq!(
        resolve_filter_query(&fv, &record_low, &ctx),
        Some(QueryValue::Str("low".to_string())),
        "uncached path: score=20 must resolve to \"low\""
    );
}

/// Test 7: A `CondCache` populated with a DIFFERENT `Cond`'s condition (distinct
/// pointer) is threaded into the context, but the `Cond` actually being
/// evaluated was NEVER prescanned — `cond_cache_get` must miss for THIS
/// condition's pointer and fall back to `compile_filter`, still producing
/// correct results. Distinct from test 6 ("no cache at all"): here the
/// cache exists and is non-empty, just irrelevant to this particular Cond.
#[test]
fn cache_populated_for_other_conditions_still_falls_back_correctly() {
    let interner = Interner::new();

    // First, independent Cond — this is the ONLY one prescanned into the cache.
    let other_cond = Cond::new(
        Filter::IsNotNull {
            field: FieldTarget::Source(id_path(&interner, &["unrelated"])),
        },
        FilterValue::Bool(true),
        FilterValue::Bool(false),
    );
    let other_fv = FilterValue::Cond {
        cond: Box::new(other_cond),
    };
    let mut cache = CondCache::new();
    prescan_cond_cache(&other_fv, &interner, &mut cache);
    assert_eq!(cache.len(), 1, "sanity: cache holds only the OTHER Cond");

    // Second, independent Cond (the score cond) — NEVER prescanned.
    let cond = make_score_cond(&interner);
    let fv = FilterValue::Cond {
        cond: Box::new(cond),
    };

    let refs = empty_refs();
    // Context carries the (irrelevantly-populated) cache.
    let ctx = FilterContext::new(&interner, &refs).with_cond_cache(&cache);

    let record_high = make_score_record(&interner, 80);
    let record_low = make_score_record(&interner, 20);

    assert_eq!(
        resolve_filter_query(&fv, &record_high, &ctx),
        Some(QueryValue::Str("high".to_string())),
        "cache-miss-for-this-Cond must still fall back to compile_filter and \
         resolve correctly (score=80 => \"high\")"
    );
    assert_eq!(
        resolve_filter_query(&fv, &record_low, &ctx),
        Some(QueryValue::Str("low".to_string())),
        "cache-miss-for-this-Cond must still fall back to compile_filter and \
         resolve correctly (score=20 => \"low\")"
    );
}

// ---------------------------------------------------------------------
// Part C — L3-RV-ENGINE-62C6F2B1: prepared plan-local slots. The hit path
// must perform NO content-key formatting, and distinct filters must not
// collide (not even across a dropped-and-reallocated tree).
// ---------------------------------------------------------------------

/// Test 8 (62C6F2B1): after the prescan, repeated cache HITS must not
/// compute a single additional content key. Before the plan-local slots,
/// every `cond_cache_get` — hit included — ran `format!("{:?}", condition)`
/// (the per-evaluation AST formatting the finding flags). The
/// `content_key_computations` counter is incremented by exactly that code
/// path, so an unchanged counter across N hits is the observable proof the
/// formatting is gone from the hit path. On the old code the counter grew
/// by 1 on EVERY call below.
#[test]
fn cond_cache_hit_path_performs_no_content_key_formatting() {
    let interner = Interner::new();
    let fv = FilterValue::Cond {
        cond: Box::new(make_score_cond(&interner)),
    };

    let mut cache = CondCache::new();
    prescan_cond_cache(&fv, &interner, &mut cache);

    // One content key per distinct prescanned condition — insert-time only.
    let after_prescan = cache.content_key_computations();
    assert_eq!(after_prescan, 1);

    let cond = as_cond(&fv);
    let first = cond_cache_get(&cache, &cond.condition).expect("prescanned cond must hit");
    for _ in 0..64 {
        let _ = cond_cache_get(&cache, &cond.condition);
    }
    let second = cond_cache_get(&cache, &cond.condition).expect("prescanned cond must hit");

    assert_eq!(
        cache.content_key_computations(),
        after_prescan,
        "hit path must not compute any content key (no AST formatting) — \
         only the prescan/insert path may"
    );
    // Same prepared slot: both hits resolve to the SAME compiled node.
    assert!(
        std::sync::Arc::ptr_eq(first, second),
        "consecutive hits must reuse the SAME prepared FilterNode slot"
    );
}

/// Test 9 (62C6F2B1): two DISTINCT conditions — one of them placed at a
/// freed slot address — must not collide. The old content-KEY-ONLY design
/// was already safe here; the new ADDRESS-KEYED slot layer must not
/// regress it: a different condition that happens to hit the same (freed)
/// slot address must be rejected by the slot's structural-hash guard and
/// must MISS, and two coexisting distinct conditions must each resolve to
/// their OWN compiled node (never each other's).
#[test]
fn cond_cache_distinct_filters_do_not_collide() {
    let interner = Interner::new();
    let mut cache = CondCache::new();

    // Tree A: score > 50. Prescan, then DROP the tree (slot address freed).
    {
        let fv_a = FilterValue::Cond {
            cond: Box::new(make_score_cond(&interner)),
        };
        prescan_cond_cache(&fv_a, &interner, &mut cache);
        assert!(!cache.is_empty());
    }

    // Tree B: a genuinely DIFFERENT condition (age < 18), freshly
    // allocated — plausibly reusing tree A's freed condition address.
    let cond_b = Cond::new(
        Filter::Lt {
            field: FieldTarget::Source(id_path(&interner, &["age"])),
            value: FilterValue::Int(18),
        },
        FilterValue::String("minor".to_string()),
        FilterValue::String("adult".to_string()),
    );
    let node_b = cond_cache_get(&cache, &cond_b.condition);
    assert!(
        node_b.is_none(),
        "a distinct condition at a (possibly reused) freed slot address must \
         MISS — the slot guard must not serve tree A's stale node"
    );

    // Both conditions coexisting in ONE tree: each slot must resolve to its
    // OWN compiled node — no cross-condition reuse.
    let _cond_a = make_score_cond(&interner);
    let both = FilterValue::Cond {
        cond: Box::new(Cond::new(
            Filter::And { filters: vec![] },
            FilterValue::Cond {
                cond: Box::new(make_score_cond(&interner)),
            },
            FilterValue::Cond {
                cond: Box::new(cond_b),
            },
        )),
    };
    prescan_cond_cache(&both, &interner, &mut cache);
    let outer = as_cond(&both);
    let then_fv = &outer.then;
    let else_fv = &outer.or_else;
    let node_a =
        cond_cache_get(&cache, &as_cond(then_fv).condition).expect("cond A must be slotted");
    let node_b2 =
        cond_cache_get(&cache, &as_cond(else_fv).condition).expect("cond B must be slotted");
    assert!(
        !std::sync::Arc::ptr_eq(node_a, node_b2),
        "two distinct prescanned conditions must resolve to DISTINCT compiled \
         nodes — no slot collision"
    );
}
