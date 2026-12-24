//! Correctness tests for `FilterNode::matches_msgpack_bytes`.
//!
//! Each test serialises an `InnerValue::Map` to msgpack bytes (exactly the same
//! path as `table.rs::insert_many`), then:
//!   (a) runs the bytes-level pre-filter, and
//!   (b) runs the compiled normal filter on the decoded `InnerValue`.
//!
//! The two results MUST agree on every test case.

use shamir_types::core::interner::{Interner, TouchInd};
use shamir_types::types::common::new_map_wc;
use shamir_types::types::value::InnerValue;

use crate::query::filter::eval_context::FilterContext;
use crate::query::filter::{compile_filter, Filter, FilterValue};
use shamir_query_types::read::FieldTarget;

// ── helpers ──────────────────────────────────────────────────────────────────

fn touch(i: &Interner, s: &str) -> shamir_types::core::interner::InternerKey {
    match i.touch_ind(s).unwrap() {
        TouchInd::Exists(k) | TouchInd::New(k) => k,
    }
}

fn make_record(interner: &Interner) -> InnerValue {
    let mut m = new_map_wc(6);
    m.insert(touch(interner, "name"), InnerValue::Str("Alice".into()));
    m.insert(touch(interner, "age"), InnerValue::Int(30));
    m.insert(touch(interner, "score"), InnerValue::F64(95.5));
    m.insert(touch(interner, "active"), InnerValue::Bool(true));
    m.insert(touch(interner, "tag"), InnerValue::Null);
    m.insert(touch(interner, "bin"), InnerValue::Bin(vec![1, 2, 3]));
    InnerValue::Map(m)
}

/// Numeric source path from names registered in the test interner.
fn touch_path(interner: &Interner, names: &[&str]) -> shamir_query_types::read::IdPath {
    shamir_query_types::read::IdPath::new(
        names
            .iter()
            .map(|n| {
                shamir_query_types::read::FieldId::new(touch(interner, n).id())
                    .expect("test interner ids are nonzero")
            })
            .collect(),
    )
    .expect("nonempty test path")
}

/// Encode a record to bytes the same way `insert_many` does.
fn encode(record: &InnerValue) -> bytes::Bytes {
    record.to_bytes().expect("encode failed")
}

/// Assert that bytes-eval and normal filter agree for a given filter.
fn assert_agree(interner: &Interner, record: &InnerValue, filter: &Filter) {
    let bytes = encode(record);
    let compiled = compile_filter(filter, interner);

    let empty_refs: shamir_types::types::common::TMap<shamir_query_types::read::OpSlot, _> =
        new_map_wc(0);
    let ctx = FilterContext::new(interner, &empty_refs);

    let normal_result = compiled.matches(record, &ctx);
    let bytes_result = compiled.matches_msgpack_bytes(&bytes);

    // Semantic identity: bytes-eval must not contradict normal eval.
    // `None` from bytes-eval is a fallback, not a disagreement.
    if let Some(br) = bytes_result {
        assert_eq!(
            br, normal_result,
            "bytes-eval ({br:?}) disagrees with normal eval ({normal_result:?}) for {filter:?}"
        );
    }
}

// ── correctness tests ─────────────────────────────────────────────────────────

#[test]
fn test_eq_string_match() {
    let i = Interner::new();
    let rec = make_record(&i);
    let filter = Filter::Eq {
        field: FieldTarget::Source(touch_path(&i, &["name"])),
        value: FilterValue::String("Alice".into()),
    };
    let bytes = encode(&rec);
    let compiled = compile_filter(&filter, &i);
    assert_eq!(compiled.matches_msgpack_bytes(&bytes), Some(true));
    assert_agree(&i, &rec, &filter);
}

#[test]
fn test_eq_string_no_match() {
    let i = Interner::new();
    let rec = make_record(&i);
    let filter = Filter::Eq {
        field: FieldTarget::Source(touch_path(&i, &["name"])),
        value: FilterValue::String("Bob".into()),
    };
    let bytes = encode(&rec);
    let compiled = compile_filter(&filter, &i);
    assert_eq!(compiled.matches_msgpack_bytes(&bytes), Some(false));
    assert_agree(&i, &rec, &filter);
}

#[test]
fn test_eq_int_match() {
    let i = Interner::new();
    let rec = make_record(&i);
    let filter = Filter::Eq {
        field: FieldTarget::Source(touch_path(&i, &["age"])),
        value: FilterValue::Int(30),
    };
    assert_agree(&i, &rec, &filter);
    let bytes = encode(&rec);
    let compiled = compile_filter(&filter, &i);
    assert_eq!(compiled.matches_msgpack_bytes(&bytes), Some(true));
}

#[test]
fn test_gt_int_match() {
    let i = Interner::new();
    let rec = make_record(&i);
    let filter = Filter::Gt {
        field: FieldTarget::Source(touch_path(&i, &["age"])),
        value: FilterValue::Int(20),
    };
    assert_agree(&i, &rec, &filter);
    let bytes = encode(&rec);
    let compiled = compile_filter(&filter, &i);
    assert_eq!(compiled.matches_msgpack_bytes(&bytes), Some(true));
}

#[test]
fn test_gt_int_no_match() {
    let i = Interner::new();
    let rec = make_record(&i);
    let filter = Filter::Gt {
        field: FieldTarget::Source(touch_path(&i, &["age"])),
        value: FilterValue::Int(50),
    };
    assert_agree(&i, &rec, &filter);
    let bytes = encode(&rec);
    let compiled = compile_filter(&filter, &i);
    assert_eq!(compiled.matches_msgpack_bytes(&bytes), Some(false));
}

#[test]
fn test_is_null_on_null_field() {
    let i = Interner::new();
    let rec = make_record(&i);
    let filter = Filter::IsNull {
        field: FieldTarget::Source(touch_path(&i, &["tag"])),
    };
    assert_agree(&i, &rec, &filter);
    let bytes = encode(&rec);
    let compiled = compile_filter(&filter, &i);
    assert_eq!(compiled.matches_msgpack_bytes(&bytes), Some(true));
}

#[test]
fn test_is_null_on_non_null_field() {
    let i = Interner::new();
    let rec = make_record(&i);
    let filter = Filter::IsNull {
        field: FieldTarget::Source(touch_path(&i, &["name"])),
    };
    assert_agree(&i, &rec, &filter);
    let bytes = encode(&rec);
    let compiled = compile_filter(&filter, &i);
    assert_eq!(compiled.matches_msgpack_bytes(&bytes), Some(false));
}

#[test]
fn test_is_not_null_on_str_field() {
    let i = Interner::new();
    let rec = make_record(&i);
    let filter = Filter::IsNotNull {
        field: FieldTarget::Source(touch_path(&i, &["name"])),
    };
    assert_agree(&i, &rec, &filter);
    let bytes = encode(&rec);
    let compiled = compile_filter(&filter, &i);
    assert_eq!(compiled.matches_msgpack_bytes(&bytes), Some(true));
}

#[test]
fn test_exists_on_present_field() {
    let i = Interner::new();
    let rec = make_record(&i);
    let filter = Filter::Exists {
        field: FieldTarget::Source(touch_path(&i, &["age"])),
    };
    assert_agree(&i, &rec, &filter);
    let bytes = encode(&rec);
    let compiled = compile_filter(&filter, &i);
    assert_eq!(compiled.matches_msgpack_bytes(&bytes), Some(true));
}

#[test]
fn test_not_exists_on_absent_field() {
    let i = Interner::new();
    let rec = make_record(&i);
    let filter = Filter::NotExists {
        field: FieldTarget::Source(touch_path(&i, &["missing"])),
    };
    assert_agree(&i, &rec, &filter);
    let bytes = encode(&rec);
    let compiled = compile_filter(&filter, &i);
    assert_eq!(compiled.matches_msgpack_bytes(&bytes), Some(true));
}

#[test]
fn test_and_both_match() {
    let i = Interner::new();
    let rec = make_record(&i);
    let filter = Filter::And {
        filters: vec![
            Filter::Eq {
                field: FieldTarget::Source(touch_path(&i, &["name"])),
                value: FilterValue::String("Alice".into()),
            },
            Filter::Eq {
                field: FieldTarget::Source(touch_path(&i, &["age"])),
                value: FilterValue::Int(30),
            },
        ],
    };
    assert_agree(&i, &rec, &filter);
    let bytes = encode(&rec);
    let compiled = compile_filter(&filter, &i);
    assert_eq!(compiled.matches_msgpack_bytes(&bytes), Some(true));
}

#[test]
fn test_and_one_fails() {
    let i = Interner::new();
    let rec = make_record(&i);
    let filter = Filter::And {
        filters: vec![
            Filter::Eq {
                field: FieldTarget::Source(touch_path(&i, &["name"])),
                value: FilterValue::String("Alice".into()),
            },
            Filter::Eq {
                field: FieldTarget::Source(touch_path(&i, &["age"])),
                value: FilterValue::Int(99),
            },
        ],
    };
    assert_agree(&i, &rec, &filter);
    let bytes = encode(&rec);
    let compiled = compile_filter(&filter, &i);
    assert_eq!(compiled.matches_msgpack_bytes(&bytes), Some(false));
}

#[test]
fn test_or_one_matches() {
    let i = Interner::new();
    let rec = make_record(&i);
    let filter = Filter::Or {
        filters: vec![
            Filter::Eq {
                field: FieldTarget::Source(touch_path(&i, &["name"])),
                value: FilterValue::String("Bob".into()),
            },
            Filter::Eq {
                field: FieldTarget::Source(touch_path(&i, &["age"])),
                value: FilterValue::Int(30),
            },
        ],
    };
    assert_agree(&i, &rec, &filter);
    let bytes = encode(&rec);
    let compiled = compile_filter(&filter, &i);
    assert_eq!(compiled.matches_msgpack_bytes(&bytes), Some(true));
}

#[test]
fn test_or_none_matches() {
    let i = Interner::new();
    let rec = make_record(&i);
    let filter = Filter::Or {
        filters: vec![
            Filter::Eq {
                field: FieldTarget::Source(touch_path(&i, &["name"])),
                value: FilterValue::String("Bob".into()),
            },
            Filter::Eq {
                field: FieldTarget::Source(touch_path(&i, &["age"])),
                value: FilterValue::Int(99),
            },
        ],
    };
    assert_agree(&i, &rec, &filter);
    let bytes = encode(&rec);
    let compiled = compile_filter(&filter, &i);
    assert_eq!(compiled.matches_msgpack_bytes(&bytes), Some(false));
}

#[test]
fn test_not_negates_match() {
    let i = Interner::new();
    let rec = make_record(&i);
    let filter = Filter::Not {
        filter: Box::new(Filter::Eq {
            field: FieldTarget::Source(touch_path(&i, &["name"])),
            value: FilterValue::String("Alice".into()),
        }),
    };
    assert_agree(&i, &rec, &filter);
    let bytes = encode(&rec);
    let compiled = compile_filter(&filter, &i);
    assert_eq!(compiled.matches_msgpack_bytes(&bytes), Some(false));
}

#[test]
fn test_regex_returns_none_fallback() {
    let i = Interner::new();
    let rec = make_record(&i);
    let filter = Filter::Regex {
        field: FieldTarget::Source(touch_path(&i, &["name"])),
        pattern: "Ali.*".into(),
    };
    let bytes = encode(&rec);
    let compiled = compile_filter(&filter, &i);
    // Regex is unsupported in bytes-eval — must return None (not false).
    assert_eq!(
        compiled.matches_msgpack_bytes(&bytes),
        None,
        "Regex should return None from bytes-eval (fall through to full decode)"
    );
    // But the normal filter agrees it's a match.
    let empty_refs: shamir_types::types::common::TMap<shamir_query_types::read::OpSlot, _> =
        new_map_wc(0);
    let ctx = FilterContext::new(&i, &empty_refs);
    assert!(compiled.matches(&rec, &ctx));
}

#[test]
fn test_eq_bool_match() {
    let i = Interner::new();
    let rec = make_record(&i);
    let filter = Filter::Eq {
        field: FieldTarget::Source(touch_path(&i, &["active"])),
        value: FilterValue::Bool(true),
    };
    assert_agree(&i, &rec, &filter);
    let bytes = encode(&rec);
    let compiled = compile_filter(&filter, &i);
    assert_eq!(compiled.matches_msgpack_bytes(&bytes), Some(true));
}

#[test]
fn test_ne_int_match() {
    let i = Interner::new();
    let rec = make_record(&i);
    let filter = Filter::Ne {
        field: FieldTarget::Source(touch_path(&i, &["age"])),
        value: FilterValue::Int(99),
    };
    assert_agree(&i, &rec, &filter);
    let bytes = encode(&rec);
    let compiled = compile_filter(&filter, &i);
    assert_eq!(compiled.matches_msgpack_bytes(&bytes), Some(true));
}

#[test]
fn test_missing_field_ne_returns_true() {
    // Ne on a missing field should match (same as normal filter semantics).
    let i = Interner::new();
    let rec = make_record(&i);
    let filter = Filter::Ne {
        field: FieldTarget::Source(touch_path(&i, &["nonexistent"])),
        value: FilterValue::Int(1),
    };
    assert_agree(&i, &rec, &filter);
}

#[test]
fn test_field_ref_returns_none_fallback() {
    // FieldRef values cannot be evaluated in bytes-eval — must return None.
    let i = Interner::new();
    let rec = make_record(&i);
    let filter = Filter::Eq {
        field: FieldTarget::Source(touch_path(&i, &["age"])),
        value: FilterValue::FieldRef {
            path: FieldTarget::Source(touch_path(&i, &["score"])),
        },
    };
    let bytes = encode(&rec);
    let compiled = compile_filter(&filter, &i);
    assert_eq!(
        compiled.matches_msgpack_bytes(&bytes),
        None,
        "FieldRef must return None from bytes-eval"
    );
}

#[test]
fn test_lte_int_boundary() {
    let i = Interner::new();
    let rec = make_record(&i);
    // age == 30, lte 30 → true; lte 29 → false
    let filter_true = Filter::Lte {
        field: FieldTarget::Source(touch_path(&i, &["age"])),
        value: FilterValue::Int(30),
    };
    let filter_false = Filter::Lte {
        field: FieldTarget::Source(touch_path(&i, &["age"])),
        value: FilterValue::Int(29),
    };
    assert_agree(&i, &rec, &filter_true);
    assert_agree(&i, &rec, &filter_false);
    let bytes = encode(&rec);
    let compiled_true = compile_filter(&filter_true, &i);
    let compiled_false = compile_filter(&filter_false, &i);
    assert_eq!(compiled_true.matches_msgpack_bytes(&bytes), Some(true));
    assert_eq!(compiled_false.matches_msgpack_bytes(&bytes), Some(false));
}

// ── #983 regression: filter.eq on a binary field ─────────────────────────────
// `make_record` inserts `bin = InnerValue::Bin(vec![1, 2, 3])`. A
// `FilterValue::Binary` literal MUST match byte-for-byte via the bytes-eval
// path (`RawScalar::Bin` vs `FilterValue::Binary`, eval_bytes.rs ~487). This
// test was written to pin down root cause #1 of #983 — a genuine engine-side
// bug, NOT a client-side issue: the resolved-value comparison path
// (`compare_values` in resolve.rs, plus its mirrors `scalar_ref_cmp`/
// `scalar_ref_cmp_qv` in shamir-types) had NO `Bin`-vs-`Bin` arm, so every
// `Eq`/`Ne`/`Gt`/`Gte`/`Lt`/`Lte` against a `Bin` field fell through to `None`
// (no match) even for byte-identical values. That gap was found and fixed in
// commit `80d08caa`, which added the `(Value::Bin(a), Value::Bin(b)) =>
// Some(a.cmp(b))` arm at resolve.rs ~204 (and the matching arms in both
// scalar_ref mirrors). #983's SECOND, independent root cause — the
// `FilterValue` untagged-enum wire ambiguity — was also fixed in that same
// commit (see `de_binary_strict` in filter_value.rs). This test guards the
// engine-side fix and must PASS.

#[test]
fn test_eq_bin_match() {
    let i = Interner::new();
    let rec = make_record(&i);
    let filter = Filter::Eq {
        field: FieldTarget::Source(touch_path(&i, &["bin"])),
        value: FilterValue::Binary(vec![1, 2, 3]),
    };
    assert_agree(&i, &rec, &filter);
    let bytes = encode(&rec);
    let compiled = compile_filter(&filter, &i);
    assert_eq!(compiled.matches_msgpack_bytes(&bytes), Some(true));
}

#[test]
fn test_eq_bin_no_match() {
    let i = Interner::new();
    let rec = make_record(&i);
    let filter = Filter::Eq {
        field: FieldTarget::Source(touch_path(&i, &["bin"])),
        value: FilterValue::Binary(vec![1, 2, 4]),
    };
    assert_agree(&i, &rec, &filter);
    let bytes = encode(&rec);
    let compiled = compile_filter(&filter, &i);
    assert_eq!(compiled.matches_msgpack_bytes(&bytes), Some(false));
}

/// A stored `float32` against an integer it cannot hold exactly.
#[test]
fn test_f32_against_a_big_integer_is_exact() {
    let i = Interner::new();
    let stored = 9_007_199_254_740_992.0_f64;
    let mut map = new_map_wc(1);
    map.insert(touch(&i, "v"), InnerValue::F64(stored));
    let mut bytes = encode(&InnerValue::Map(map)).to_vec();
    // Rewrite the float64 as a float32, as a third-party client may send it.
    let at = bytes.len() - 9;
    assert_eq!(bytes[at], 0xcb);
    bytes.truncate(at);
    bytes.push(0xca);
    bytes.extend_from_slice(&(stored as f32).to_be_bytes());

    let filter = Filter::Ne {
        field: FieldTarget::Source(touch_path(&i, &["v"])),
        value: FilterValue::Int(9_007_199_254_740_993),
    };
    let compiled = compile_filter(&filter, &i);
    assert_eq!(compiled.matches_msgpack_bytes(&bytes), Some(true));
}
