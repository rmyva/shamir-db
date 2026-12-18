//! Standalone timing harness for ORDER BY hotspot breakdown.
//!
//! Measures wall-clock time for each ORDER BY phase and isolates the cost
//! of field resolution from sort/swap overhead.
//!
//! Run: cargo run --release --example prof_order_by
//!
//! Note: J1 migration — apply_select (legacy value path) removed; harness now uses
//! apply_select_value (QueryValue) + apply_order_by_qv. Key-extraction
//! analysis uses QueryValue::Map field access.

use std::time::Instant;

use shamir_engine_query::query::read::{apply_order_by_qv, apply_pagination, apply_select_value};
use shamir_funclib::scalar_resolver::ScalarResolver;
use shamir_query_types::read::{
    FieldId, FieldTarget, IdPath, OrderBy, OrderByItem, OrderDirection, Pagination, Select,
    SelectItem,
};
use shamir_types::core::interner::{Interner, InternerKey, TouchInd};
use shamir_types::types::common::{new_map, new_map_wc};
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::{InnerValue, QueryValue};

fn touch(interner: &Interner, s: &str) -> InternerKey {
    match interner.touch_ind(s).unwrap() {
        TouchInd::Exists(k) | TouchInd::New(k) => k,
    }
}

fn single_field(interner: &Interner, name: &str) -> FieldTarget {
    FieldTarget::Source(
        IdPath::new(vec![FieldId::new(touch(interner, name).id()).unwrap()]).unwrap(),
    )
}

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
        touch(interner, "created_at"),
        InnerValue::Int(1_700_000_000 + idx as i64),
    );
    InnerValue::Map(m)
}

fn main() {
    let interner = Interner::new();
    for k in ["id", "name", "email", "score", "created_at"] {
        let _ = interner.touch_ind(k);
    }

    let n: u64 = 100_000;

    let t0 = Instant::now();
    let raw: Vec<(RecordId, InnerValue)> = (0..n)
        .map(|i| (RecordId::new(), make_record(&interner, i as u32)))
        .collect();
    let t_create = t0.elapsed();
    println!("create {n} records:      {t_create:?}");

    let select_all = Select {
        items: vec![SelectItem::All],
        distinct: false,
    };
    let t1 = Instant::now();
    let projected: Vec<QueryValue> = apply_select_value(
        &raw,
        &select_all,
        &interner,
        ScalarResolver::builtins_only(),
    )
    .unwrap();
    let t_select = t1.elapsed();
    println!("apply_select_value:      {t_select:?}");

    let order_by_email = OrderBy {
        items: vec![OrderByItem {
            field: single_field(&interner, "email"),
            direction: OrderDirection::Asc,
            nulls: None,
        }],
    };
    // ORDER BY targets source fields, not projected output slots: empty
    // output-slot key map.
    let slot_keys = new_map();

    // ── Run 1: Full apply_order_by_qv (production path) ──────────────
    let mut email_times = Vec::new();
    for i in 0..5 {
        let mut c = projected.clone();
        let t = Instant::now();
        apply_order_by_qv(&mut c, &order_by_email, &interner, &slot_keys);
        let e = t.elapsed();
        email_times.push(e);
        if i == 0 {
            println!("apply_order_by_qv (email):  {e:?}");
        }
    }

    // ── Run 2: Sort with pre-extracted keys, in-place Value swaps ─
    // This isolates the cost of per-comparison field access by removing it.
    let email_keys: Vec<String> = projected
        .iter()
        .map(|v| match v {
            QueryValue::Map(m) => match m.get("email") {
                Some(QueryValue::Str(s)) => s.clone(),
                _ => String::new(),
            },
            _ => String::new(),
        })
        .collect();

    let mut preextract_times = Vec::new();
    for _ in 0..5 {
        let mut c = projected.clone();
        let keys = email_keys.clone();
        let t = Instant::now();
        let mut idx: Vec<usize> = (0..c.len()).collect();
        idx.sort_by(|&a, &b| keys[a].cmp(&keys[b]));
        // Apply permutation: drain into Option vec, pick by index
        let mut tmp: Vec<Option<QueryValue>> = c.drain(..).map(Some).collect();
        let sorted: Vec<QueryValue> = idx
            .into_iter()
            .map(|i| tmp[i].take().expect("index used once"))
            .collect();
        let e = t.elapsed();
        preextract_times.push(e);
        drop(sorted);
    }
    println!(
        "sort+permute (pre-extracted email): {:?}",
        preextract_times.iter().min().unwrap()
    );

    // ── Run 3: Just the permutation (no sort) ─────────────────────
    // Measures the cost of moving 100k QueryValue objects
    let identity_perm: Vec<usize> = (0..projected.len()).collect();
    let mut permute_times = Vec::new();
    for _ in 0..5 {
        let mut c = projected.clone();
        let t = Instant::now();
        let mut tmp: Vec<Option<QueryValue>> = c.drain(..).map(Some).collect();
        let sorted: Vec<QueryValue> = identity_perm
            .iter()
            .map(|&i| tmp[i].take().expect("index used once"))
            .collect();
        let e = t.elapsed();
        permute_times.push(e);
        drop(sorted);
    }
    println!(
        "permute only (identity): {:?}",
        permute_times.iter().min().unwrap()
    );

    // ── Run 4: Pre-extract cost ───────────────────────────────────
    let mut extract_times = Vec::new();
    for _ in 0..5 {
        let t = Instant::now();
        let _keys: Vec<String> = projected
            .iter()
            .map(|v| match v {
                QueryValue::Map(m) => match m.get("email") {
                    Some(QueryValue::Str(s)) => s.clone(),
                    _ => String::new(),
                },
                _ => String::new(),
            })
            .collect();
        let e = t.elapsed();
        extract_times.push(e);
    }
    println!(
        "pre-extract email keys:  {:?}",
        extract_times.iter().min().unwrap()
    );

    // ── Score sort ────────────────────────────────────────────────
    let order_by_score = OrderBy {
        items: vec![OrderByItem {
            field: single_field(&interner, "score"),
            direction: OrderDirection::Asc,
            nulls: None,
        }],
    };
    let mut score_times = Vec::new();
    for i in 0..5 {
        let mut c = projected.clone();
        let t = Instant::now();
        apply_order_by_qv(&mut c, &order_by_score, &interner, &slot_keys);
        let e = t.elapsed();
        score_times.push(e);
        if i == 0 {
            println!("apply_order_by_qv (score):  {e:?}");
        }
    }

    // ── Clone cost ────────────────────────────────────────────────
    let t_clone = Instant::now();
    let _cloned = projected.clone();
    let t_clone_dur = t_clone.elapsed();
    println!("clone 100k QueryValues:  {t_clone_dur:?}");

    // ── Pagination ────────────────────────────────────────────────
    let mut c_pag = projected.clone();
    apply_order_by_qv(&mut c_pag, &order_by_email, &interner, &slot_keys);
    let t_pag = Instant::now();
    let (limited, _) = apply_pagination(
        c_pag,
        &Pagination::LimitOffset {
            limit: Some(100),
            offset: 0,
        },
        false,
    );
    let t_pag_dur = t_pag.elapsed();
    println!(
        "apply_pagination(100):   {t_pag_dur:?}  (len={})",
        limited.len()
    );

    // ══════════════════════════════════════════════════════════════
    // SUMMARY
    // ══════════════════════════════════════════════════════════════
    let avg_email = email_times.iter().sum::<std::time::Duration>() / 5;
    let avg_score = score_times.iter().sum::<std::time::Duration>() / 5;
    let avg_preextract = preextract_times.iter().sum::<std::time::Duration>() / 5;
    let avg_permute = permute_times.iter().sum::<std::time::Duration>() / 5;
    let avg_extract = extract_times.iter().sum::<std::time::Duration>() / 5;
    let min_email = email_times.iter().min().unwrap();
    let min_preextract = preextract_times.iter().min().unwrap();
    let min_permute = permute_times.iter().min().unwrap();

    println!("\n========== RESULTS ==========");
    println!("Records: {n}  (QueryValue path)");
    println!();
    println!("Phase timings (avg of 5):");
    println!("  apply_order_by_qv (email):   {avg_email:?}  (min: {min_email:?})");
    println!("  apply_order_by_qv (score):   {avg_score:?}");
    println!("  sort+permute (pre-extracted):{avg_preextract:?}  (min: {min_preextract:?})");
    println!("  permute only (identity):     {avg_permute:?}  (min: {min_permute:?})");
    println!("  pre-extract email keys:      {avg_extract:?}");
    println!("  apply_select_value (proj):   {t_select:?}");
    println!("  clone:                       {t_clone_dur:?}");
    println!("  apply_pagination (limit 100):{t_pag_dur:?}");

    println!("\n========== BREAKDOWN ==========");
    let pure_sort_with_permute = *min_preextract;
    let pure_permute = *min_permute;
    let pure_sort = pure_sort_with_permute.saturating_sub(pure_permute);
    let lookup_plus_swap_overhead = min_email.saturating_sub(pure_sort_with_permute);

    println!("Pure sort logic (sort_indices - permute): {pure_sort:?}");
    println!("Pure Value permutation:                   {pure_permute:?}");
    println!("Sort+permute (pre-extracted):              {pure_sort_with_permute:?}");
    println!("Full sort (with lookup):                   {min_email:?}");
    println!();
    println!("Lookup + swap overhead (full - pre-extracted): {lookup_plus_swap_overhead:?}");
    println!(
        "  as % of full sort: {:.1}%",
        if min_email.as_nanos() > 0 {
            lookup_plus_swap_overhead.as_secs_f64() / min_email.as_secs_f64() * 100.0
        } else {
            0.0
        }
    );
    println!(
        "  pure sort+permute as % of full sort: {:.1}%",
        if min_email.as_nanos() > 0 {
            pure_sort_with_permute.as_secs_f64() / min_email.as_secs_f64() * 100.0
        } else {
            0.0
        }
    );

    // What fraction of the full read pipeline is ORDER BY?
    let total_pipeline = t_select + *min_email + t_pag_dur;
    println!();
    println!("Full read pipeline (select + sort + paginate): {total_pipeline:?}");
    println!(
        "  select:      {:.1}% ({t_select:?})",
        t_select.as_secs_f64() / total_pipeline.as_secs_f64() * 100.0
    );
    println!(
        "  order_by:    {:.1}% ({min_email:?})",
        min_email.as_secs_f64() / total_pipeline.as_secs_f64() * 100.0
    );
    println!(
        "  pagination:  {:.1}% ({t_pag_dur:?})",
        t_pag_dur.as_secs_f64() / total_pipeline.as_secs_f64() * 100.0
    );

    println!("\n========== VERDICT ==========");
    let overhead_pct = if min_email.as_nanos() > 0 {
        lookup_plus_swap_overhead.as_secs_f64() / min_email.as_secs_f64() * 100.0
    } else {
        0.0
    };
    println!(
        "Lookup + swap overhead is ~{:.0}% of ORDER BY time.",
        overhead_pct
    );
    println!(
        "ORDER BY is {:.1}% of the full read pipeline.",
        min_email.as_secs_f64() / total_pipeline.as_secs_f64() * 100.0
    );
    println!();
    println!("Top hotspots (estimated from timing isolation):");
    println!(
        "  1. Field lookup in comparator + swap overhead — {:.0}% of sort",
        overhead_pct
    );
    println!(
        "  2. Pure sort logic (comparison + index manipulation) — {:.0}% of sort",
        100.0 - overhead_pct
    );
    println!(
        "  3. apply_select_value (projection) — {:.0}% of pipeline",
        t_select.as_secs_f64() / total_pipeline.as_secs_f64() * 100.0
    );
    println!();
    if overhead_pct > 10.0 {
        println!("CONCLUSION: Field lookup IS a significant hotspot");
        println!(
            "(~{:.0}% of sort time). Consider pre-extracted sort keys.",
            overhead_pct
        );
    } else {
        println!("CONCLUSION: Field lookup is NOT a bottleneck.");
    }
}
