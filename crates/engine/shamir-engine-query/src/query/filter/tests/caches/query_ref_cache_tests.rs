//! Test coverage for `QueryRefCache` (F2) — the lazily-populated
//! `$query`/`QueryRef` resolution cache.
//!
//! F2 is structurally DIFFERENT from F1 (`FieldPathCache`): F1's cache is
//! populated EAGERLY at prescan time because a `FieldRef`'s resolution is
//! 100% static per query. A `$query`/`QueryRef`'s resolution depends on
//! `ctx.resolved_refs` — runtime scan data that does NOT exist at
//! `SelectProjection::new()` time — so F2's cache slots are RESERVED at
//! prescan time but FILLED LAZILY on the first row that hits each node
//! (via `OnceLock::get_or_init`), mirroring `In`'s `ref_column_sets`
//! pattern (`filter_node.rs`).
//!
//! Part A (test 1): structural / content-identity / recursion coverage for
//! `prescan_query_ref_cache`.
//! Part B (test 2): the F2-SPECIFIC lazy-population proof — the `OnceLock`
//! is empty before the first `resolve_filter_query` call and populated after.
//! Part C (tests 3-5): the DECISIVE equivalence tests — cache-HIT path
//! (`with_query_ref_cache`) and cache-MISS path (`query_ref_cache: None`)
//! produce IDENTICAL results, across TWO different `ctx.resolved_refs` scans
//! (proving the cache is per-scan fresh, not stale/shared across unrelated
//! queries), for both the Call-value path and the Read-records path, plus the
//! missing-alias collapse-to-None case.
//! Part D (test 6): the engine-level integration test through the real
//! production seam (`SelectProjection::new` → `project_value`), proving the
//! wiring is live and consistent per record.

use std::sync::Arc;

use shamir_funclib::scalar_resolver::ScalarResolver;
use shamir_types::core::interner::Interner;
use shamir_types::types::common::{new_map, TMap};
use shamir_types::types::value::QueryValue;

use crate::query::filter::eval::resolve_filter_query;

use crate::query::filter::eval_context::FilterContext;
use crate::query::filter::query_ref_cache::{
    prescan_query_ref_cache, query_ref_key, QueryRefCache,
};
use crate::query::filter::tests::eval_tests::shared::helpers::{fid, id_path};
use shamir_query_types::read::query_result::QueryResultValue;
use shamir_query_types::read::{FieldId, NavStep, OpSlot};
use shamir_query_types::write::DVal;

use crate::query::filter::{Cond, Filter, FilterValue, FnCall};
use crate::query::read::select_projection::SelectProjection;
use crate::query::read::{QueryRecord, QueryResult};
use shamir_query_types::read::FieldTarget;

/// A minimal `QueryResult` carrying a Call-result `value` (the value-first
/// path — `resolve_query_ref_value` applies `path` to `value`, not `records`).
fn call_result(value: DVal) -> QueryResult {
    QueryResult::with_value(QueryResultValue::Call(value))
}

/// A minimal `QueryResult` carrying one `Direct` record (the Read-records
/// path — `resolve_query_ref_value` indexes `records` via a `[n].field` path).
fn read_result(field: &str, val: QueryValue) -> QueryResult {
    let mut rec = new_map();
    rec.insert(field.to_string(), val);
    QueryResult::records_only(vec![QueryRecord::Direct(QueryValue::Map(rec))])
}

/// Build a `resolved_refs` map with a single alias `key` → `qr`.
fn refs_of(key: OpSlot, qr: QueryResult) -> TMap<OpSlot, QueryResult> {
    let mut m = new_map();
    m.insert(key, qr);
    m
}

/// Compute the SAME content-derived key `prescan_query_ref_cache` inserts
/// (`query_ref_key`, group 13 Defect 2 fix). Named `fv_ref_addr` for
/// minimal diff against the pre-fix test bodies below — it no longer
/// returns an address, just the cache's actual `String` key.
fn fv_ref_addr(fv: &FilterValue) -> String {
    query_ref_key(fv)
}

/// A trivially-empty record (the `QueryRef` arm never reads the record, so
/// any `RecordRef`-shaped value works; reuse `InnerValue::Null` like the rest
/// of the filter test suite).
fn null_record() -> shamir_types::types::value::InnerValue {
    shamir_types::types::value::InnerValue::Null
}

// ---------------------------------------------------------------------
// Part A — direct unit tests for prescan_query_ref_cache
// ---------------------------------------------------------------------

/// Test 1: `prescan_query_ref_cache` reserves a slot for a bare `QueryRef`
/// AND recurses into every documented shape that can embed a nested
/// `QueryRef` (FnCall args, Expr args, Cond branches, the Cond condition's
/// Filter operands). Table-driven: each case nests a `QueryRef` at a distinct
/// position and asserts the nested node IS reserved after a single prescan.
#[test]
fn prescan_recurses_into_all_documented_shapes() {
    let interner = Interner::new();
    // Case 0: a bare QueryRef at the root.
    {
        let fv = FilterValue::query_ref(OpSlot(0));
        let mut cache: QueryRefCache = new_map();
        prescan_query_ref_cache(&fv, &mut cache);
        assert!(
            cache.get(&fv_ref_addr(&fv)).is_some(),
            "bare QueryRef must be reserved"
        );
    }

    // Case 1: inside FilterValue::FnCall's args.
    {
        let nested_fv = FilterValue::query_ref(OpSlot(0));
        let fv = FilterValue::FnCall {
            call: FnCall::complex("strings/upper", vec![nested_fv]),
        };
        let mut cache: QueryRefCache = new_map();
        prescan_query_ref_cache(&fv, &mut cache);
        let FilterValue::FnCall { call } = &fv else {
            unreachable!()
        };
        assert!(
            cache.get(&fv_ref_addr(&call.args()[0])).is_some(),
            "FnCall arg QueryRef must be reserved"
        );
    }

    // Case 2: inside FilterValue::Expr's args.
    {
        let nested_fv = FilterValue::query_ref(OpSlot(0));
        let fv = FilterValue::Expr {
            expr: crate::query::filter::FilterExpr::concat(vec![
                nested_fv,
                FilterValue::String("!".to_string()),
            ]),
        };
        let mut cache: QueryRefCache = new_map();
        prescan_query_ref_cache(&fv, &mut cache);
        let FilterValue::Expr { expr } = &fv else {
            unreachable!()
        };
        assert!(
            cache.get(&fv_ref_addr(&expr.args[0])).is_some(),
            "Expr arg QueryRef must be reserved"
        );
    }

    // Case 3: inside a Cond's `then` branch.
    {
        let inner_fv = FilterValue::query_ref(OpSlot(0));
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
        let mut cache: QueryRefCache = new_map();
        prescan_query_ref_cache(&fv, &mut cache);
        let FilterValue::Cond { cond } = &fv else {
            unreachable!()
        };
        assert!(
            cache.get(&fv_ref_addr(&cond.then)).is_some(),
            "Cond's own `then` branch nested QueryRef must be reserved"
        );
    }

    // Case 4: inside the condition Filter itself — Filter::Eq { value: <nested
    // QueryRef> }. Exercises prescan_filter's walk.
    {
        let inner_fv = FilterValue::query_ref(OpSlot(0));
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
        let mut cache: QueryRefCache = new_map();
        prescan_query_ref_cache(&fv, &mut cache);
        let FilterValue::Cond { cond } = &fv else {
            unreachable!()
        };
        let Filter::Eq { value, .. } = cond.condition.as_ref() else {
            unreachable!()
        };
        assert!(
            cache.get(&fv_ref_addr(value)).is_some(),
            "QueryRef embedded inside Filter::Eq's `value` operand must be reserved \
             via prescan_filter"
        );
    }
}

// ---------------------------------------------------------------------
// Part B — lazy-population proof (the F2-specific test)
// ---------------------------------------------------------------------

/// Test 2: the `OnceLock` cell is EMPTY before the first
/// `resolve_filter_query` call on a `QueryRef` node, and POPULATED after.
/// This is the structural difference from F1 (whose `FieldPathCache` is
/// eagerly populated at prescan): F2 can only RESERVE a slot at prescan
/// time; the value is filled lazily on the first row.
#[test]
fn once_lock_populated_lazily_on_first_call() {
    let interner = Interner::new();
    let fv = FilterValue::query_ref(OpSlot(0));

    // Reserve the slot via prescan.
    let mut cache: QueryRefCache = new_map();
    prescan_query_ref_cache(&fv, &mut cache);
    let cell = cache
        .get(&fv_ref_addr(&fv))
        .expect("prescan reserved the slot");

    // BEFORE the first resolve: the OnceLock is uninitialized (get() == None).
    assert!(
        cell.get().is_none(),
        "OnceLock must be EMPTY before the first resolve_filter_query call \
         (lazy population — F2 reserves the slot, it does not fill it at prescan time)"
    );

    // Run one resolve against a populated resolved_refs.
    let refs = refs_of(OpSlot(0), call_result(DVal::Int(42)));
    let ctx = FilterContext::new(&interner, &refs).with_query_ref_cache(&cache);
    let rec = null_record();
    let out = resolve_filter_query(&fv, &rec, &ctx);

    // AFTER the first resolve: the OnceLock is initialized (get() == Some).
    assert_eq!(out, Some(QueryValue::Int(42)));
    assert!(
        cell.get().is_some(),
        "OnceLock must be POPULATED after the first resolve_filter_query call"
    );
    // And the cached value matches what was resolved.
    assert_eq!(
        cell.get().unwrap(),
        &Some(QueryValue::Int(42)),
        "the populated cell must hold exactly the resolved value"
    );
}

// ---------------------------------------------------------------------
// Part C — DECISIVE equivalence: cache-HIT and cache-MISS paths produce
// IDENTICAL results, across TWO different resolved_refs scans.
// ---------------------------------------------------------------------

/// Test 3 (brief Verification §1, mandatory): the cache-HIT path
/// (`with_query_ref_cache`) and the cache-MISS path (`query_ref_cache: None`)
/// produce IDENTICAL results for the same `$query`-referencing filter, across
/// TWO different `ctx.resolved_refs` scans (different values under the same
/// alias). Each scan gets its OWN fresh `QueryRefCache` (built + prescanned
/// per scan, exactly as `SelectProjection::new` does per query), proving the
/// cache is per-scan fresh — never stale/shared across unrelated scans.
#[test]
fn cached_and_uncached_query_ref_identical_across_two_scans() {
    let interner = Interner::new();
    let rec = null_record();

    // The SAME owned QueryRef node is reused across both scans for clarity
    // (a fresh, content-identical clone per scan would work identically
    // now that the cache is content-keyed — see group 13 Defect 2 fix).
    let fv = FilterValue::query_ref(OpSlot(0));

    // ── Scan A: resolved_refs["q"] = Call result value Int(42) ─────────
    let refs_a = refs_of(OpSlot(0), call_result(DVal::Int(42)));
    let mut cache_a: QueryRefCache = new_map();
    prescan_query_ref_cache(&fv, &mut cache_a);
    let ctx_cached_a = FilterContext::new(&interner, &refs_a).with_query_ref_cache(&cache_a);
    let ctx_uncached_a = FilterContext::new(&interner, &refs_a);
    let cached_a = resolve_filter_query(&fv, &rec, &ctx_cached_a);
    let uncached_a = resolve_filter_query(&fv, &rec, &ctx_uncached_a);
    assert_eq!(
        cached_a, uncached_a,
        "scan A: cache-HIT and cache-MISS must agree"
    );
    assert_eq!(cached_a, Some(QueryValue::Int(42)), "scan A value");

    // ── Scan B: resolved_refs["q"] = Call result value Str("hello") ────
    // A FRESH cache (built + prescanned for THIS scan, mirroring
    // SelectProjection's per-query rebuild). If the cache were naively
    // reused from scan A, scan B would wrongly return Int(42).
    let refs_b = refs_of(OpSlot(0), call_result(DVal::String("hello".to_string())));
    let mut cache_b: QueryRefCache = new_map();
    prescan_query_ref_cache(&fv, &mut cache_b);
    let ctx_cached_b = FilterContext::new(&interner, &refs_b).with_query_ref_cache(&cache_b);
    let ctx_uncached_b = FilterContext::new(&interner, &refs_b);
    let cached_b = resolve_filter_query(&fv, &rec, &ctx_cached_b);
    let uncached_b = resolve_filter_query(&fv, &rec, &ctx_uncached_b);
    assert_eq!(
        cached_b, uncached_b,
        "scan B: cache-HIT and cache-MISS must agree"
    );
    assert_eq!(
        cached_b,
        Some(QueryValue::Str("hello".to_string())),
        "scan B value — proves the per-scan cache is NOT stale/shared \
         (a reused-from-A cache would return Int(42) here)"
    );
}

/// Test 4: equivalence for the Read-records path with a MULTI-SEGMENT path
/// (`[0].field`) — the exact per-row string path parsing + Map navigation
/// walk F2 eliminates. Two records (different field values) resolve through
/// the SAME cache, proving the cache holds the per-scan-invariant target
/// (the path string + referenced record are static across one scan, so the
/// value is identical for both records of that scan).
#[test]
fn cached_uncached_identical_for_records_path() {
    let interner = Interner::new();

    // `$query` ref with a multi-segment path: `[0].score` → index record 0,
    // then walk into `.score`. This is the path that used to be re-parsed
    // (`find(']')` / `parse::<usize>` / `strip_prefix('.')`) per row.
    // Field step: the spelling the record's document key uses must be the
    // registered spelling of the referenced field id.
    let score_id = fid(&interner, "score");
    let fv = FilterValue::query_ref_with_path(
        OpSlot(0),
        vec![
            NavStep::Index(0),
            NavStep::Field(FieldId::new(score_id.get()).expect("nonzero")),
        ],
    );

    // resolved_refs[slot 0] = one record { score: 7 } keyed by the
    // registered spelling of `score`.
    let spelling = interner
        .get_str(&shamir_types::core::interner::InternerKey::new(
            score_id.get(),
        ))
        .map(|spelling| spelling.to_string())
        .unwrap_or_else(|| "score".to_string());
    let refs = refs_of(OpSlot(0), read_result(&spelling, QueryValue::Int(7)));

    let mut cache: QueryRefCache = new_map();
    prescan_query_ref_cache(&fv, &mut cache);
    let ctx_cached = FilterContext::new(&interner, &refs).with_query_ref_cache(&cache);
    let ctx_uncached = FilterContext::new(&interner, &refs);

    // The cached target is the SAME for every row of this scan (the path
    // string + referenced QueryResult are scan-invariant), so two distinct
    // records both resolve to the cached value 7.
    let r0 = null_record();
    let r1 = null_record();
    for (i, row) in [r0, r1].iter().enumerate() {
        let cached = resolve_filter_query(&fv, row, &ctx_cached);
        let uncached = resolve_filter_query(&fv, row, &ctx_uncached);
        assert_eq!(
            cached, uncached,
            "records-path row {i}: cache-HIT and cache-MISS must agree"
        );
        assert_eq!(
            cached,
            Some(QueryValue::Int(7)),
            "records-path value row {i}"
        );
    }

    // The cell is populated after the scan.
    let cell = cache.get(&fv_ref_addr(&fv)).expect("slot reserved");
    assert_eq!(cell.get(), Some(&Some(QueryValue::Int(7))));
}

/// Test 5: missing-alias collapse — both paths agree that an unknown alias
/// resolves to `None`. The cache stores `Some(None)` (a populated cell whose
/// inner value is `None`), proving the lazy path caches the miss correctly
/// rather than re-probing per row.
#[test]
fn missing_alias_collapses_identically_and_caches_the_miss() {
    let interner = Interner::new();
    let fv = FilterValue::query_ref(OpSlot(9));
    let rec = null_record();

    // Empty resolved_refs — alias "nope" is absent.
    let refs: TMap<OpSlot, QueryResult> = new_map();
    let mut cache: QueryRefCache = new_map();
    prescan_query_ref_cache(&fv, &mut cache);
    let ctx_cached = FilterContext::new(&interner, &refs).with_query_ref_cache(&cache);
    let ctx_uncached = FilterContext::new(&interner, &refs);

    let cached = resolve_filter_query(&fv, &rec, &ctx_cached);
    let uncached = resolve_filter_query(&fv, &rec, &ctx_uncached);
    assert_eq!(cached, uncached, "missing-alias: both paths return None");
    assert_eq!(cached, None);

    // The cell is initialized to `None` (the miss is cached, not re-probed).
    let cell = cache.get(&fv_ref_addr(&fv)).expect("slot reserved");
    assert_eq!(
        cell.get(),
        Some(&None),
        "a missing alias must populate the cell with Some(None) — the miss is \
         cached so subsequent rows skip the resolved_refs probe entirely"
    );
}

// ---------------------------------------------------------------------
// Part D — engine-level integration through the production seam.
// ---------------------------------------------------------------------

/// The production cache resolves real refs, not a cached miss. Red before
/// B14: both rows emitted Null despite the caller supplying @q.
#[test]
fn select_projection_wires_query_ref_cache_and_evaluates_per_record() {
    let interner = Arc::new(Interner::new());

    // SELECT strings/upper(@q) — a FnCall wrapping a $query ref (numeric
    // DTO construction; the output slot 0 maps to the derived label, which
    // for a Function item is the function name).
    let select = crate::query::read::Select {
        items: vec![shamir_query_types::read::SelectItem::Function {
            name: "strings/upper".to_string(),
            args: vec![FilterValue::query_ref(OpSlot(0))],
            alias: shamir_query_types::read::OutputSlot(0),
        }],
        distinct: false,
    };
    let refs = refs_of(OpSlot(0), call_result(DVal::String("hello".into())));
    let ctx = FilterContext::new(&interner, &refs);

    // Built ONCE — this populates `funcs_query_ref_cache` internally via
    // `prescan_query_ref_cache`, the real production call site under test.
    let proj = SelectProjection::new(&select, &interner, ScalarResolver::builtins_only())
        .unwrap()
        .with_context(&ctx);

    let rec_a = null_record();
    let rec_b = null_record();
    let qval_a = proj.project_value(&rec_a, &interner).unwrap();
    let qval_b = proj.project_value(&rec_b, &interner).unwrap();

    // Both rows must resolve the same execution-local query reference.
    match &qval_a {
        QueryValue::Map(m) => {
            assert_eq!(
                m.get("strings/upper"),
                Some(&QueryValue::Str("HELLO".into())),
                "first record: caller's @q must resolve"
            );
        }
        _ => panic!("expected QueryValue::Map, got {:?}", qval_a),
    }
    match &qval_b {
        QueryValue::Map(m) => {
            assert_eq!(
                m.get("strings/upper"),
                Some(&QueryValue::Str("HELLO".into())),
                "second record: same projection, same consistent result via the wired cache path"
            );
        }
        _ => panic!("expected QueryValue::Map, got {:?}", qval_b),
    }

    // Rebind after the old cell was populated. Reusing its HELLO snapshot
    // would incorrectly make this execution sticky.
    let refs_next = refs_of(OpSlot(0), call_result(DVal::String("next".into())));
    let ctx_next = FilterContext::new(&interner, &refs_next);
    let proj_next = proj.with_context(&ctx_next);
    let QueryValue::Map(next) = proj_next.project_value(&rec_a, &interner).unwrap() else {
        panic!("expected projected map");
    };
    assert_eq!(
        next.get("strings/upper"),
        Some(&QueryValue::Str("NEXT".into()))
    );
}
