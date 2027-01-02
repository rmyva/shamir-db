//! Collection-membership filter tests: In/NotIn over literals, QueryRef
//! columns, InSet and $contains variants.

use crate::query::filter::eval::compile_filter;
use crate::query::filter::eval_context::FilterContext;
use crate::query::filter::filter_node::FilterNode;
use crate::query::filter::{Filter, FilterValue};
use crate::query::read::{QueryRecord, QueryResult};
use num_bigint::BigInt;
use rust_decimal::Decimal;
use shamir_query_types::read::{NavStep, OpSlot, OutputSlot};
use shamir_types::core::interner::Interner;
use shamir_types::mpack;
use shamir_types::record_view::{scalar_ref_numeric_eq, ScalarRef};
use shamir_types::types::common::{new_map, new_set, TMap};
use shamir_types::types::value::{InnerValue, QueryValue};

use shamir_query_types::read::FieldTarget;

// ============================================================================
// In / NotIn — literal values
// ============================================================================

use crate::query::filter::tests::eval_tests::shared::helpers::{
    empty_refs, fid, fv_field_ref, id_path, make_alice_record, make_list_record, make_set_record,
};
#[test]
fn query_ref_columns_match_big_and_text_probes_exactly() {
    let interner = Interner::new();
    let path = vec![NavStep::All, NavStep::Field(fid(&interner, "id"))];
    let mut refs: TMap<OpSlot, QueryResult> = new_map();
    refs.insert(
        OpSlot(0),
        QueryResult::records_only(vec![
            QueryRecord::Direct(QueryValue::Map({
                let mut map = new_map();
                map.insert("id".into(), QueryValue::Big(BigInt::from(1u64 << 63)));
                map
            })),
            QueryRecord::Direct(QueryValue::Map({
                let mut map = new_map();
                map.insert("id".into(), QueryValue::Str("plain".into()));
                map
            })),
        ]),
    );
    let ctx = FilterContext::new(&interner, &refs);
    let field = FieldTarget::Source(id_path(&interner, &["n"]));
    let in_node = compile_filter(
        &Filter::In {
            field: field.clone(),
            values: vec![FilterValue::query_ref_with_path(OpSlot(0), path.clone())],
        },
        &interner,
    );
    let not_in_node = compile_filter(
        &Filter::NotIn {
            field,
            values: vec![FilterValue::query_ref_with_path(OpSlot(0), path)],
        },
        &interner,
    );
    for (probe, expected) in [
        (InnerValue::Str("plain".into()), true),
        (InnerValue::Str("9223372036854775808".into()), true),
        (InnerValue::Str("09223372036854775808".into()), true),
        (InnerValue::Str("9_223_372_036_854_775_808".into()), false),
        (InnerValue::Str("not-a-number".into()), false),
        (InnerValue::F64((1u64 << 63) as f64), true),
        (InnerValue::F64(-((1u64 << 63) as f64)), false),
        (InnerValue::F64(-0.0), false),
        (InnerValue::Int(9_007_199_254_740_992), false),
        (InnerValue::F64(f64::NAN), false),
        (InnerValue::Int(i64::MAX), false),
    ] {
        let mut map = new_map();
        map.insert(interner.touch_ind("n").unwrap().into_key(), probe);
        let record = InnerValue::Map(map);
        assert_eq!(in_node.matches(&record, &ctx), expected);
        assert_eq!(not_in_node.matches(&record, &ctx), !expected);
    }
}

#[test]
fn test_in_literal_match() {
    let interner = Interner::new();
    let record = make_alice_record(&interner);
    let refs = empty_refs();
    let ctx = FilterContext::new(&interner, &refs);

    let filter = Filter::In {
        field: FieldTarget::Source(id_path(&interner, &["status"])),
        values: vec![
            FilterValue::String("active".to_string()),
            FilterValue::String("pending".to_string()),
        ],
    };
    let cb = compile_filter(&filter, &interner);
    assert!(cb.matches(&record, &ctx));
}

#[test]
fn test_in_literal_no_match() {
    let interner = Interner::new();
    let record = make_alice_record(&interner);
    let refs = empty_refs();
    let ctx = FilterContext::new(&interner, &refs);

    let filter = Filter::In {
        field: FieldTarget::Source(id_path(&interner, &["status"])),
        values: vec![
            FilterValue::String("deleted".to_string()),
            FilterValue::String("banned".to_string()),
        ],
    };
    let cb = compile_filter(&filter, &interner);
    assert!(!cb.matches(&record, &ctx));
}

#[test]
fn test_not_in_literal() {
    let interner = Interner::new();
    let record = make_alice_record(&interner);
    let refs = empty_refs();
    let ctx = FilterContext::new(&interner, &refs);

    let filter = Filter::NotIn {
        field: FieldTarget::Source(id_path(&interner, &["status"])),
        values: vec![
            FilterValue::String("deleted".to_string()),
            FilterValue::String("banned".to_string()),
        ],
    };
    let cb = compile_filter(&filter, &interner);
    assert!(cb.matches(&record, &ctx)); // "active" not in ["deleted", "banned"]
}

// ============================================================================
// In / NotIn — QueryRef column
// ============================================================================

#[test]
fn test_in_query_ref_column() {
    let interner = Interner::new();

    // Record: {user_id: 2}
    let mut map = new_map();
    let k = interner.touch_ind("user_id").unwrap().into_key();
    map.insert(k, InnerValue::Int(2));
    let record = InnerValue::Map(map);

    // Query result: "allowed_users" => [{id: 1}, {id: 2}, {id: 5}]
    let mut refs: TMap<OpSlot, QueryResult> = new_map();
    refs.insert(
        OpSlot(0),
        QueryResult::records_only(vec![
            QueryRecord::Direct(mpack!({"id": 1})),
            QueryRecord::Direct(mpack!({"id": 2})),
            QueryRecord::Direct(mpack!({"id": 5})),
        ]),
    );

    let ctx = FilterContext::new(&interner, &refs);

    // user_id IN @allowed_users[].id
    let filter = Filter::In {
        field: FieldTarget::Source(id_path(&interner, &["user_id"])),
        values: vec![FilterValue::query_ref_with_path(
            OpSlot(0),
            vec![NavStep::All, NavStep::Field(fid(&interner, "id"))],
        )],
    };
    let cb = compile_filter(&filter, &interner);
    assert!(cb.matches(&record, &ctx)); // 2 is in [1, 2, 5]
}

#[test]
fn test_in_query_ref_column_no_match() {
    let interner = Interner::new();

    let mut map = new_map();
    let k = interner.touch_ind("user_id").unwrap().into_key();
    map.insert(k, InnerValue::Int(99));
    let record = InnerValue::Map(map);

    let mut refs: TMap<OpSlot, QueryResult> = new_map();
    refs.insert(
        OpSlot(0),
        QueryResult::records_only(vec![
            QueryRecord::Direct(mpack!({"id": 1})),
            QueryRecord::Direct(mpack!({"id": 2})),
        ]),
    );

    let ctx = FilterContext::new(&interner, &refs);

    let filter = Filter::In {
        field: FieldTarget::Source(id_path(&interner, &["user_id"])),
        values: vec![FilterValue::query_ref_with_path(
            OpSlot(0),
            vec![NavStep::All, NavStep::Field(fid(&interner, "id"))],
        )],
    };
    let cb = compile_filter(&filter, &interner);
    assert!(!cb.matches(&record, &ctx)); // 99 not in [1, 2]
}

#[test]
fn test_not_in_query_ref_column() {
    let interner = Interner::new();

    let mut map = new_map();
    let k = interner.touch_ind("user_id").unwrap().into_key();
    map.insert(k, InnerValue::Int(99));
    let record = InnerValue::Map(map);

    let mut refs: TMap<OpSlot, QueryResult> = new_map();
    refs.insert(
        OpSlot(0),
        QueryResult::records_only(vec![
            QueryRecord::Direct(mpack!({"id": 1})),
            QueryRecord::Direct(mpack!({"id": 2})),
        ]),
    );

    let ctx = FilterContext::new(&interner, &refs);

    let filter = Filter::NotIn {
        field: FieldTarget::Source(id_path(&interner, &["user_id"])),
        values: vec![FilterValue::query_ref_with_path(
            OpSlot(0),
            vec![NavStep::All, NavStep::Field(fid(&interner, "id"))],
        )],
    };
    let cb = compile_filter(&filter, &interner);
    assert!(cb.matches(&record, &ctx)); // 99 not in [1, 2]
}

// ============================================================================
// InSet fast path — compile-time HashSet when all values are literals
// ============================================================================

#[test]
fn test_in_all_literals_compiles_to_inset() {
    use crate::query::filter::filter_node::FilterNode;
    let interner = Interner::new();
    // Touch the field so the interner knows it; otherwise compile_filter returns False.
    interner.touch_ind("status").unwrap();
    let filter = Filter::In {
        field: FieldTarget::Source(id_path(&interner, &["status"])),
        values: vec![
            FilterValue::String("a".to_string()),
            FilterValue::String("b".to_string()),
            FilterValue::String("c".to_string()),
        ],
    };
    let node = compile_filter(&filter, &interner);
    assert!(
        matches!(node, FilterNode::InSet { .. }),
        "all-literal $in must compile to InSet"
    );
}

#[test]
fn test_in_with_query_ref_compiles_to_in_vec() {
    use crate::query::filter::filter_node::FilterNode;
    let interner = Interner::new();
    interner.touch_ind("user_id").unwrap();
    let filter = Filter::In {
        field: FieldTarget::Source(id_path(&interner, &["user_id"])),
        values: vec![FilterValue::query_ref_with_path(
            OpSlot(0),
            vec![NavStep::All, NavStep::Field(fid(&interner, "id"))],
        )],
    };
    let node = compile_filter(&filter, &interner);
    assert!(
        matches!(node, FilterNode::In { .. }),
        "non-literal value must fall back to In (linear scan)"
    );
}

#[test]
fn test_inset_match_present() {
    let interner = Interner::new();
    let record = make_alice_record(&interner);
    let refs = empty_refs();
    let ctx = FilterContext::new(&interner, &refs);

    let filter = Filter::In {
        field: FieldTarget::Source(id_path(&interner, &["status"])),
        values: vec![
            FilterValue::String("active".to_string()),
            FilterValue::String("pending".to_string()),
            FilterValue::String("suspended".to_string()),
        ],
    };
    let cb = compile_filter(&filter, &interner);
    // record.status == "active" — must match
    assert!(cb.matches(&record, &ctx));
}

#[test]
fn test_inset_match_absent() {
    let interner = Interner::new();
    let record = make_alice_record(&interner);
    let refs = empty_refs();
    let ctx = FilterContext::new(&interner, &refs);

    let filter = Filter::In {
        field: FieldTarget::Source(id_path(&interner, &["status"])),
        values: vec![
            FilterValue::String("deleted".to_string()),
            FilterValue::String("banned".to_string()),
        ],
    };
    let cb = compile_filter(&filter, &interner);
    // record.status == "active" — must NOT match
    assert!(!cb.matches(&record, &ctx));
}

#[test]
fn test_not_inset_match() {
    let interner = Interner::new();
    let record = make_alice_record(&interner);
    let refs = empty_refs();
    let ctx = FilterContext::new(&interner, &refs);

    // $nin with all literals → InSet, negate=true
    let filter = Filter::NotIn {
        field: FieldTarget::Source(id_path(&interner, &["status"])),
        values: vec![
            FilterValue::String("deleted".to_string()),
            FilterValue::String("banned".to_string()),
        ],
    };
    let cb = compile_filter(&filter, &interner);
    // record.status == "active" — not in ["deleted","banned"] → true
    assert!(cb.matches(&record, &ctx));
}

// ============================================================================
// Contains / ContainsAny / ContainsAll
// ============================================================================

#[test]
fn test_contains_string_substring() {
    let interner = Interner::new();
    let record = make_alice_record(&interner);
    let refs = empty_refs();
    let ctx = FilterContext::new(&interner, &refs);

    let filter = Filter::Contains {
        field: FieldTarget::Source(id_path(&interner, &["name"])),
        value: FilterValue::String("lic".to_string()),
    };
    let cb = compile_filter(&filter, &interner);
    assert!(cb.matches(&record, &ctx)); // "Alice" contains "lic"
}

#[test]
fn test_contains_string_no_match() {
    let interner = Interner::new();
    let record = make_alice_record(&interner);
    let refs = empty_refs();
    let ctx = FilterContext::new(&interner, &refs);

    let filter = Filter::Contains {
        field: FieldTarget::Source(id_path(&interner, &["name"])),
        value: FilterValue::String("xyz".to_string()),
    };
    let cb = compile_filter(&filter, &interner);
    assert!(!cb.matches(&record, &ctx));
}

#[test]
fn test_contains_list() {
    let interner = Interner::new();
    let record = make_list_record(&interner);
    let refs = empty_refs();
    let ctx = FilterContext::new(&interner, &refs);

    let filter = Filter::Contains {
        field: FieldTarget::Source(id_path(&interner, &["tags"])),
        value: FilterValue::String("rust".to_string()),
    };
    let cb = compile_filter(&filter, &interner);
    assert!(cb.matches(&record, &ctx));
}

#[test]
fn test_contains_list_no_match() {
    let interner = Interner::new();
    let record = make_list_record(&interner);
    let refs = empty_refs();
    let ctx = FilterContext::new(&interner, &refs);

    let filter = Filter::Contains {
        field: FieldTarget::Source(id_path(&interner, &["tags"])),
        value: FilterValue::String("python".to_string()),
    };
    let cb = compile_filter(&filter, &interner);
    assert!(!cb.matches(&record, &ctx));
}

#[test]
fn test_contains_set() {
    let interner = Interner::new();
    let record = make_set_record(&interner);
    let refs = empty_refs();
    let ctx = FilterContext::new(&interner, &refs);

    let filter = Filter::Contains {
        field: FieldTarget::Source(id_path(&interner, &["roles"])),
        value: FilterValue::String("admin".to_string()),
    };
    let cb = compile_filter(&filter, &interner);
    assert!(cb.matches(&record, &ctx));
}

#[test]
fn test_contains_set_no_match() {
    let interner = Interner::new();
    let record = make_set_record(&interner);
    let refs = empty_refs();
    let ctx = FilterContext::new(&interner, &refs);

    let filter = Filter::Contains {
        field: FieldTarget::Source(id_path(&interner, &["roles"])),
        value: FilterValue::String("superadmin".to_string()),
    };
    let cb = compile_filter(&filter, &interner);
    assert!(!cb.matches(&record, &ctx));
}

#[test]
fn test_contains_any_list_match() {
    let interner = Interner::new();
    let record = make_list_record(&interner);
    let refs = empty_refs();
    let ctx = FilterContext::new(&interner, &refs);

    let filter = Filter::ContainsAny {
        field: FieldTarget::Source(id_path(&interner, &["tags"])),
        values: vec![
            FilterValue::String("python".to_string()),
            FilterValue::String("rust".to_string()),
        ],
    };
    let cb = compile_filter(&filter, &interner);
    assert!(cb.matches(&record, &ctx)); // tags contains "rust"
}

#[test]
fn test_contains_any_list_no_match() {
    let interner = Interner::new();
    let record = make_list_record(&interner);
    let refs = empty_refs();
    let ctx = FilterContext::new(&interner, &refs);

    let filter = Filter::ContainsAny {
        field: FieldTarget::Source(id_path(&interner, &["tags"])),
        values: vec![
            FilterValue::String("python".to_string()),
            FilterValue::String("java".to_string()),
        ],
    };
    let cb = compile_filter(&filter, &interner);
    assert!(!cb.matches(&record, &ctx));
}

#[test]
fn test_contains_all_list_match() {
    let interner = Interner::new();
    let record = make_list_record(&interner);
    let refs = empty_refs();
    let ctx = FilterContext::new(&interner, &refs);

    let filter = Filter::ContainsAll {
        field: FieldTarget::Source(id_path(&interner, &["tags"])),
        values: vec![
            FilterValue::String("rust".to_string()),
            FilterValue::String("db".to_string()),
        ],
    };
    let cb = compile_filter(&filter, &interner);
    assert!(cb.matches(&record, &ctx)); // tags contains both "rust" and "db"
}

#[test]
fn test_contains_all_list_partial_match() {
    let interner = Interner::new();
    let record = make_list_record(&interner);
    let refs = empty_refs();
    let ctx = FilterContext::new(&interner, &refs);

    let filter = Filter::ContainsAll {
        field: FieldTarget::Source(id_path(&interner, &["tags"])),
        values: vec![
            FilterValue::String("rust".to_string()),
            FilterValue::String("python".to_string()),
        ],
    };
    let cb = compile_filter(&filter, &interner);
    assert!(!cb.matches(&record, &ctx)); // tags has "rust" but not "python"
}

#[test]
fn test_contains_any_set_match() {
    let interner = Interner::new();
    let record = make_set_record(&interner);
    let refs = empty_refs();
    let ctx = FilterContext::new(&interner, &refs);

    let filter = Filter::ContainsAny {
        field: FieldTarget::Source(id_path(&interner, &["roles"])),
        values: vec![
            FilterValue::String("admin".to_string()),
            FilterValue::String("superadmin".to_string()),
        ],
    };
    let cb = compile_filter(&filter, &interner);
    assert!(cb.matches(&record, &ctx));
}

#[test]
fn test_contains_all_set_match() {
    let interner = Interner::new();
    let record = make_set_record(&interner);
    let refs = empty_refs();
    let ctx = FilterContext::new(&interner, &refs);

    let filter = Filter::ContainsAll {
        field: FieldTarget::Source(id_path(&interner, &["roles"])),
        values: vec![
            FilterValue::String("admin".to_string()),
            FilterValue::String("user".to_string()),
        ],
    };
    let cb = compile_filter(&filter, &interner);
    assert!(cb.matches(&record, &ctx));
}

// ============================================================================
// $contains_all — duplicate-element correctness (ContainsAllSet fast path)
// ============================================================================

#[test]
fn test_contains_all_list_duplicate_stands_in_for_missing_value() {
    // Fast-path closure of the duplicate-counting bug: `tags = ["a", "a"]`
    // must NOT satisfy `$contains_all: ["a", "b"]` — "b" is genuinely absent,
    // even though both "a" elements are members of the required set. The
    // all-literal value list selects ContainsAllSet; the old raw-hit count
    // wrongly returned a match here.
    let interner = Interner::new();
    let refs = empty_refs();
    let ctx = FilterContext::new(&interner, &refs);

    let mut map = new_map();
    let k_tags = interner.touch_ind("tags").unwrap().into_key();
    map.insert(
        k_tags,
        InnerValue::List(vec![
            InnerValue::Str("a".to_string()),
            InnerValue::Str("a".to_string()),
        ]),
    );
    let record = InnerValue::Map(map);

    let filter = Filter::ContainsAll {
        field: FieldTarget::Source(id_path(&interner, &["tags"])),
        values: vec![
            FilterValue::String("a".to_string()),
            FilterValue::String("b".to_string()),
        ],
    };
    let cb = compile_filter(&filter, &interner);
    assert!(
        !cb.matches(&record, &ctx),
        "duplicate 'a' must not stand in for the absent required value 'b'"
    );
}

#[test]
fn test_contains_all_list_duplicate_with_all_values_present() {
    // Positive counterpart: a field that duplicates a required value AND
    // genuinely contains every required value still matches.
    let interner = Interner::new();
    let refs = empty_refs();
    let ctx = FilterContext::new(&interner, &refs);

    let mut map = new_map();
    let k_tags = interner.touch_ind("tags").unwrap().into_key();
    map.insert(
        k_tags,
        InnerValue::List(vec![
            InnerValue::Str("a".to_string()),
            InnerValue::Str("b".to_string()),
            InnerValue::Str("a".to_string()),
        ]),
    );
    let record = InnerValue::Map(map);

    let filter = Filter::ContainsAll {
        field: FieldTarget::Source(id_path(&interner, &["tags"])),
        values: vec![
            FilterValue::String("a".to_string()),
            FilterValue::String("b".to_string()),
        ],
    };
    let cb = compile_filter(&filter, &interner);
    assert!(cb.matches(&record, &ctx));
}

#[test]
fn test_contains_all_fast_slow_parity() {
    // The all-literal form compiles to ContainsAllSet (the O(field_len) fast
    // path). Replacing one value with a `$ref` forces the ContainsAll slow
    // path (its value resolves at match time to the same literal). Both paths
    // must agree on every input — in particular the duplicate-elements case
    // that previously diverged.
    let interner = Interner::new();
    let refs = empty_refs();
    let ctx = FilterContext::new(&interner, &refs);

    let k_tags = interner.touch_ind("tags").unwrap().into_key();
    let k_needle = interner.touch_ind("needle").unwrap().into_key();

    // Fast path: all-literal `["a", "b"]` -> ContainsAllSet.
    let fast_filter = Filter::ContainsAll {
        field: FieldTarget::Source(id_path(&interner, &["tags"])),
        values: vec![
            FilterValue::String("a".to_string()),
            FilterValue::String("b".to_string()),
        ],
    };
    let fast_cb = compile_filter(&fast_filter, &interner);

    // Slow path: `["a", {"$ref": "needle"}]` -> ContainsAll. The record carries
    // `needle: "b"`, so the resolved value set is identical to the fast path's.
    let slow_filter = Filter::ContainsAll {
        field: FieldTarget::Source(id_path(&interner, &["tags"])),
        values: vec![
            FilterValue::String("a".to_string()),
            fv_field_ref(&interner, &["needle"]),
        ],
    };
    let slow_cb = compile_filter(&slow_filter, &interner);

    // (tags, expected_match). The required set is always {"a", "b"}.
    let cases: &[(&[&str], bool)] = &[
        (&["a", "a"], false),     // duplicate, missing "b" — the original bug
        (&["a", "b", "a"], true), // duplicate, all present
        (&["a", "b"], true),      // exact
        (&["a", "b", "c"], true), // superset
        (&["a"], false),          // subset, missing "b"
        (&[], false),             // empty field
    ];

    for (tags, expected) in cases {
        let mut map = new_map();
        map.insert(
            k_tags.clone(),
            InnerValue::List(
                tags.iter()
                    .map(|t| InnerValue::Str((*t).to_string()))
                    .collect(),
            ),
        );
        map.insert(k_needle.clone(), InnerValue::Str("b".to_string()));
        let record = InnerValue::Map(map);

        let fast = fast_cb.matches(&record, &ctx);
        let slow = slow_cb.matches(&record, &ctx);
        assert_eq!(
            fast, slow,
            "fast/slow divergence for tags={:?}: fast={} slow={}",
            tags, fast, slow
        );
        assert_eq!(
            fast, *expected,
            "unexpected result for tags={:?}: got {} want {}",
            tags, fast, expected
        );
    }
}

#[test]
fn typed_column_membership_matches_scalar_numeric_oracle() {
    let interner = Interner::new();
    let typed_values = [
        QueryValue::Dec(Decimal::new(150, 2)),
        QueryValue::Dec(Decimal::from(1)),
        QueryValue::Big(BigInt::from(1)),
        QueryValue::Big(BigInt::from(0)),
        QueryValue::Dec(Decimal::from(10)),
        QueryValue::Big(BigInt::from(10)),
        QueryValue::Int(1),
    ];
    for typed in [&typed_values[..1], &typed_values[..]] {
        let rows = typed
            .iter()
            .map(|value| {
                QueryRecord::Direct(QueryValue::Map({
                    let mut map = new_map();
                    map.insert("value".into(), value.clone());
                    map
                }))
            })
            .collect::<Vec<_>>();
        let mut refs: TMap<OpSlot, QueryResult> = new_map();
        refs.insert(OpSlot(0), QueryResult::records_only(rows));
        let ctx = FilterContext::new(&interner, &refs);
        let ref_value = |step| {
            FilterValue::query_ref_with_path(
                OpSlot(0),
                vec![step, NavStep::Field(fid(&interner, "value"))],
            )
        };
        let texts = [
            "1.50",
            "01",
            "+1",
            "-0",
            "1_0",
            "1.00000000000000000000000000001",
            "nonnumeric",
        ];
        for (index, value) in (0_u64..).zip(typed.iter()) {
            for text in texts {
                let expected = scalar_ref_numeric_eq(ScalarRef::Str(text), value);
                let mut map = new_map();
                map.insert(
                    interner.touch_ind("n").unwrap().into_key(),
                    InnerValue::Str(text.into()),
                );
                let record = InnerValue::Map(map);
                let in_filter = Filter::In {
                    field: FieldTarget::Source(id_path(&interner, &["n"])),
                    values: vec![ref_value(NavStep::Index(index))],
                };
                let not_in_filter = Filter::NotIn {
                    field: FieldTarget::Source(id_path(&interner, &["n"])),
                    values: vec![ref_value(NavStep::Index(index))],
                };
                assert_eq!(
                    compile_filter(&in_filter, &interner).matches(&record, &ctx),
                    expected,
                    "index {index}: {text}"
                );
                assert_eq!(
                    compile_filter(&not_in_filter, &interner).matches(&record, &ctx),
                    !expected,
                    "not index {index}: {text}"
                );
            }
        }
        let all = ref_value(NavStep::All);
        let first = ref_value(NavStep::Index(0));
        for text in texts {
            let expected = typed
                .iter()
                .any(|value| scalar_ref_numeric_eq(ScalarRef::Str(text), value));
            let mut map = new_map();
            map.insert(
                interner.touch_ind("n").unwrap().into_key(),
                InnerValue::Str(text.into()),
            );
            let record = InnerValue::Map(map);
            let in_filter = Filter::In {
                field: FieldTarget::Source(id_path(&interner, &["n"])),
                values: vec![all.clone()],
            };
            let not_in_filter = Filter::NotIn {
                field: FieldTarget::Source(id_path(&interner, &["n"])),
                values: vec![all.clone()],
            };
            let all_matches = compile_filter(&in_filter, &interner).matches(&record, &ctx);
            let not_all_matches = compile_filter(&not_in_filter, &interner).matches(&record, &ctx);
            assert_eq!(all_matches, expected, "All: {text}");
            assert_eq!(not_all_matches, !expected, "Not All: {text}");

            if typed.len() == 1 {
                let index_filter = Filter::In {
                    field: FieldTarget::Source(id_path(&interner, &["n"])),
                    values: vec![first.clone()],
                };
                let not_index_filter = Filter::NotIn {
                    field: FieldTarget::Source(id_path(&interner, &["n"])),
                    values: vec![first.clone()],
                };
                assert_eq!(
                    all_matches,
                    compile_filter(&index_filter, &interner).matches(&record, &ctx),
                    "single-row All vs Index(0): {text}"
                );
                assert_eq!(
                    not_all_matches,
                    compile_filter(&not_index_filter, &interner).matches(&record, &ctx),
                    "single-row Not All vs Not Index(0): {text}"
                );
            }
        }
    }
}

#[test]
fn output_column_index_all_matches_typed_decimal_text_both_directions() {
    let interner = Interner::new();
    let record = InnerValue::Map(new_map());
    let texts = ["10", "010", "+10", "1_0", "nonnumeric"];

    for typed in [
        QueryValue::Dec(Decimal::from(10)),
        QueryValue::Big(BigInt::from(10)),
    ] {
        for text in texts {
            let expected = scalar_ref_numeric_eq(ScalarRef::Str(text), &typed);
            for (output_value, referenced_value) in [
                (QueryValue::Str(text.into()), typed.clone()),
                (typed.clone(), QueryValue::Str(text.into())),
            ] {
                let rows = vec![QueryRecord::Direct(QueryValue::Map({
                    let mut map = new_map();
                    map.insert("value".into(), referenced_value);
                    map
                }))];
                let mut refs: TMap<OpSlot, QueryResult> = new_map();
                refs.insert(OpSlot(0), QueryResult::records_only(rows));
                let mut slots: TMap<u64, QueryValue> = new_map();
                slots.insert(0, output_value);
                let ctx = FilterContext::new(&interner, &refs).with_slot_values(&slots);

                for negate in [false, true] {
                    let mut step_matches = [false; 2];
                    for (step_index, step) in
                        [NavStep::Index(0), NavStep::All].into_iter().enumerate()
                    {
                        let filter = if negate {
                            Filter::NotIn {
                                field: FieldTarget::Output(OutputSlot(0)),
                                values: vec![FilterValue::query_ref_with_path(
                                    OpSlot(0),
                                    vec![step, NavStep::Field(fid(&interner, "value"))],
                                )],
                            }
                        } else {
                            Filter::In {
                                field: FieldTarget::Output(OutputSlot(0)),
                                values: vec![FilterValue::query_ref_with_path(
                                    OpSlot(0),
                                    vec![step, NavStep::Field(fid(&interner, "value"))],
                                )],
                            }
                        };
                        let matched = compile_filter(&filter, &interner).matches(&record, &ctx);
                        step_matches[step_index] = matched;
                        assert_eq!(
                            matched,
                            expected != negate,
                            "typed={typed:?}, text={text:?}, step={step:?}, negate={negate}"
                        );
                    }
                    assert_eq!(
                        step_matches[0], step_matches[1],
                        "Index(0) vs All: typed={typed:?}, text={text:?}, negate={negate}"
                    );
                }
            }
        }
    }
}

#[test]
fn literal_fast_membership_nodes_match_typed_decimal_and_big_text_oracle() {
    let interner = Interner::new();
    let key = interner.touch_ind("n").unwrap().into_key();
    let refs = empty_refs();
    let ctx = FilterContext::new(&interner, &refs);
    let typed = [
        QueryValue::Dec(Decimal::new(150, 2)),
        QueryValue::Dec(Decimal::from(1)),
        QueryValue::Big(BigInt::from(1)),
        QueryValue::Big(BigInt::from(0)),
        QueryValue::Dec(Decimal::from(10)),
        QueryValue::Big(BigInt::from(10)),
        QueryValue::Int(1),
    ];
    for value in &typed {
        let (has_dec, has_big) = match value {
            QueryValue::Dec(_) => (true, false),
            QueryValue::Big(_) => (false, true),
            _ => (false, false),
        };
        let mut required = new_set();
        required.insert(value.clone());
        let in_node = FilterNode::InSet {
            field_path: [key.clone()].into_iter().collect(),
            values: required.clone(),
            negate: false,
            has_dec,
            has_big,
        };
        let any_node = FilterNode::ContainsAnySet {
            field_path: [key.clone()].into_iter().collect(),
            values: required.clone(),
            has_dec,
            has_big,
        };
        let all_node = FilterNode::ContainsAllSet {
            field_path: [key.clone()].into_iter().collect(),
            dec_big_positions: crate::query::filter::filter_node::dec_big_positions(&required),
            values: required,
        };
        for text in [
            "1.50",
            "01",
            "+1",
            "-0",
            "1_0",
            "1.00000000000000000000000000001",
            "nonnumeric",
        ] {
            let expected = scalar_ref_numeric_eq(ScalarRef::Str(text), value);
            let mut scalar_map = new_map();
            scalar_map.insert(key.clone(), InnerValue::Str(text.into()));
            let scalar = InnerValue::Map(scalar_map);
            let mut list_map = new_map();
            list_map.insert(
                key.clone(),
                InnerValue::List(vec![InnerValue::Str(text.into())]),
            );
            let list = InnerValue::Map(list_map);
            let mut set_map = new_map();
            let mut items = new_set();
            items.insert(InnerValue::Str(text.into()));
            set_map.insert(key.clone(), InnerValue::Set(items));
            let set = InnerValue::Map(set_map);
            assert_eq!(
                in_node.matches(&scalar, &ctx),
                expected,
                "InSet {value:?}: {text}"
            );
            assert_eq!(
                any_node.matches(&list, &ctx),
                expected,
                "ContainsAnySet {value:?}: {text}"
            );
            assert_eq!(
                any_node.matches(&set, &ctx),
                expected,
                "ContainsAnySet (set) {value:?}: {text}"
            );
            assert_eq!(
                all_node.matches(&list, &ctx),
                expected,
                "ContainsAllSet {value:?}: {text}"
            );
            assert_eq!(
                all_node.matches(&set, &ctx),
                expected,
                "ContainsAllSet (set) {value:?}: {text}"
            );
        }
    }
}
