//! #2724 — compiled numeric membership fast miss.
//!
//! When an all-literal membership set contains no `Dec`/`Big` member, missed
//! Int/F64 probes cannot be rescued by exact-numeric fallback, so the scan is
//! skipped. Sets with either numeric kind keep exact cross-variant matching;
//! NaN never matches. The tests count fallback calls on numeric fast misses.
//!
//! The `exact_numeric_scans()` oracle (thread-local, `cfg(test)`-gated)
//! counts actual fallback-scan calls, so the tests below fail on the old
//! code, which scanned the set on every numeric miss.

use crate::query::filter::eval::compile_filter;
use crate::query::filter::eval_context::FilterContext;
use crate::query::filter::filter_node::{
    exact_numeric_scans, reset_exact_numeric_scans, reset_text_parses, text_parses,
};
use crate::query::filter::tests::eval_tests::shared::helpers::{empty_refs, fid, id_path};
use crate::query::filter::{Filter, FilterValue};
use crate::query::read::{QueryRecord, QueryResult};
use shamir_query_types::read::{FieldTarget, NavStep, OpSlot, OutputSlot};
use shamir_types::core::interner::Interner;
use shamir_types::mpack;
use shamir_types::types::common::{new_map, new_set, TMap};
use shamir_types::types::value::{InnerValue, QueryValue};

/// Disjoint-integer `$in` over an all-Int literal set: a numeric miss must
/// NOT run the exact-numeric fallback scan (old code scanned all M members).
#[test]
fn inset_all_int_disjoint_miss_skips_exact_scan() {
    let interner = Interner::new();
    let mut map = new_map();
    let k = interner.touch_ind("n").unwrap().into_key();
    map.insert(k, InnerValue::Int(10_000));
    let record = InnerValue::Map(map);
    let refs = empty_refs();
    let ctx = FilterContext::new(&interner, &refs);

    let filter = Filter::In {
        field: FieldTarget::Source(id_path(&interner, &["n"])),
        values: (0i64..32).map(FilterValue::Int).collect(),
    };
    let node = compile_filter(&filter, &interner);
    reset_exact_numeric_scans();
    assert!(
        !node.matches(&record, &ctx),
        "Int(10_000) must NOT match $in [0..32]"
    );
    assert_eq!(
        exact_numeric_scans(),
        0,
        "an all-Int set with no Dec/Big member must skip the exact-numeric fallback scan"
    );
}

/// Same shape as above but the set DOES contain a `Dec` member: the exact
/// fallback must still run on a miss (and still find nothing here), and a
/// cross-variant hit through `Dec` must still match — behaviour preserved.
#[test]
fn inset_with_dec_member_keeps_exact_fallback() {
    let interner = Interner::new();
    let refs = empty_refs();
    let ctx = FilterContext::new(&interner, &refs);

    let mut values = new_set();
    values.insert(QueryValue::Int(1));
    values.insert(QueryValue::Dec(rust_decimal::Decimal::from(500)));
    let mut map = new_map();
    let k = interner.touch_ind("n").unwrap().into_key();
    map.insert(k.clone(), InnerValue::Int(999));
    let record = InnerValue::Map(map);

    let node = crate::query::filter::filter_node::FilterNode::InSet {
        field_path: [k.clone()].into_iter().collect(),
        values,
        negate: false,
        has_dec: true,
        has_big: false,
    };
    reset_exact_numeric_scans();
    assert!(
        !node.matches(&record, &ctx),
        "Int(999) must NOT match [1, Dec(500)]"
    );
    assert!(
        exact_numeric_scans() >= 1,
        "a set with a Dec member must still run the exact-numeric fallback on a miss"
    );

    // Cross-variant hit: Int(500) probe rescued by the Dec(500) member.
    let mut hit_map = new_map();
    hit_map.insert(k, InnerValue::Int(500));
    let hit_record = InnerValue::Map(hit_map);
    assert!(
        node.matches(&hit_record, &ctx),
        "Int(500) must match Dec(500) via the exact fallback"
    );
}

/// Mixed exact + NaN: a `NaN` member never matches anything (the ONE rule),
/// while exact Int/F64/Dec members keep matching through the fast probes.
#[test]
fn inset_mixed_nan_member_never_matches() {
    let interner = Interner::new();
    let refs = empty_refs();
    let ctx = FilterContext::new(&interner, &refs);
    let k = interner.touch_ind("n").unwrap().into_key();

    let mut values = new_set();
    values.insert(QueryValue::Int(1));
    values.insert(QueryValue::F64(f64::NAN));
    values.insert(QueryValue::Dec(rust_decimal::Decimal::from(2)));
    let make = |v: InnerValue| {
        let mut map = new_map();
        map.insert(k.clone(), v);
        InnerValue::Map(map)
    };

    let node = crate::query::filter::filter_node::FilterNode::InSet {
        field_path: [k.clone()].into_iter().collect(),
        values,
        negate: false,
        has_dec: true,
        has_big: false,
    };

    assert!(node.matches(&make(InnerValue::Int(1)), &ctx));
    assert!(node.matches(&make(InnerValue::Dec(rust_decimal::Decimal::from(2))), &ctx));
    assert!(
        !node.matches(&make(InnerValue::F64(f64::NAN)), &ctx),
        "NaN field matches nothing, even when NaN is a set member"
    );
}

#[test]
fn in_and_not_in_disjoint_integer_columns_skip_exact_scans() {
    for negate in [false, true] {
        let interner = Interner::new();
        let refs: TMap<OpSlot, QueryResult> = {
            let mut refs = new_map();
            refs.insert(
                OpSlot(0),
                QueryResult::records_only(vec![
                    QueryRecord::Direct(mpack!({
                        "id": 1,
                    })),
                    QueryRecord::Direct(mpack!({
                        "id": 2,
                    })),
                ]),
            );
            refs
        };
        let ctx = FilterContext::new(&interner, &refs);
        let value = FilterValue::query_ref_with_path(
            OpSlot(0),
            vec![NavStep::All, NavStep::Field(fid(&interner, "id"))],
        );
        let filter = if negate {
            Filter::NotIn {
                field: FieldTarget::Source(id_path(&interner, &["n"])),
                values: vec![value],
            }
        } else {
            Filter::In {
                field: FieldTarget::Source(id_path(&interner, &["n"])),
                values: vec![value],
            }
        };
        let node = compile_filter(&filter, &interner);
        for probe in [
            InnerValue::Int(10_000),
            InnerValue::Int(20_000),
            InnerValue::F64(10_000.5),
            InnerValue::F64(20_000.5),
        ] {
            let mut record_map = new_map();
            record_map.insert(interner.touch_ind("n").unwrap().into_key(), probe);
            let record = InnerValue::Map(record_map);
            reset_exact_numeric_scans();
            assert_eq!(node.matches(&record, &ctx), negate);
            assert_eq!(exact_numeric_scans(), 0);
        }
    }
}

/// String probes against an integer/float-only `$in` column skip both text parses
/// and exact numeric fallback scans.
#[test]
fn text_probes_skip_decimal_and_big_parsing_for_integer_float_all_column() {
    let interner = Interner::new();
    let mut refs: TMap<OpSlot, QueryResult> = new_map();
    refs.insert(
        OpSlot(0),
        QueryResult::records_only(vec![
            QueryRecord::Direct(mpack!({"value": 7})),
            QueryRecord::Direct(mpack!({"value": 8.5})),
        ]),
    );
    let ctx = FilterContext::new(&interner, &refs);
    let filter = Filter::In {
        field: FieldTarget::Source(id_path(&interner, &["probe"])),
        values: vec![FilterValue::query_ref_with_path(
            OpSlot(0),
            vec![NavStep::All, NavStep::Field(fid(&interner, "value"))],
        )],
    };
    let node = compile_filter(&filter, &interner);

    for text in ["7", "8.5", "999"] {
        let mut map = new_map();
        map.insert(
            interner.touch_ind("probe").unwrap().into_key(),
            InnerValue::Str(text.into()),
        );
        reset_text_parses();
        reset_exact_numeric_scans();
        assert!(!node.matches(&InnerValue::Map(map), &ctx));
        assert_eq!(text_parses(), 0, "integer/float-only All column: {text}");
        assert_eq!(
            exact_numeric_scans(),
            0,
            "integer/float-only All column: {text}"
        );
    }
}

#[test]
fn text_probe_parse_counters_keep_decimal_and_big_positive_controls() {
    for (typed, text) in [
        (QueryValue::Dec("1.50".parse().unwrap()), "1.50"),
        (
            QueryValue::Big("9223372036854775808".parse().unwrap()),
            "9223372036854775808",
        ),
    ] {
        let interner = Interner::new();
        let mut refs: TMap<OpSlot, QueryResult> = new_map();
        refs.insert(
            OpSlot(0),
            QueryResult::records_only(vec![QueryRecord::Direct(QueryValue::Map({
                let mut row = new_map();
                row.insert("value".into(), typed);
                row
            }))]),
        );
        let ctx = FilterContext::new(&interner, &refs);
        let filter = Filter::In {
            field: FieldTarget::Source(id_path(&interner, &["probe"])),
            values: vec![FilterValue::query_ref_with_path(
                OpSlot(0),
                vec![NavStep::All, NavStep::Field(fid(&interner, "value"))],
            )],
        };
        let node = compile_filter(&filter, &interner);
        let mut map = new_map();
        map.insert(
            interner.touch_ind("probe").unwrap().into_key(),
            InnerValue::Str(text.into()),
        );
        reset_text_parses();
        reset_exact_numeric_scans();
        assert!(
            node.matches(&InnerValue::Map(map), &ctx),
            "typed member {text}"
        );
        assert_eq!(text_parses(), 1, "typed member {text} should parse once");
        assert_eq!(exact_numeric_scans(), 0, "typed member {text}");
    }
}

#[test]
fn exact_decimal_leaf_matches_text_inset() {
    let interner = Interner::new();
    let refs = empty_refs();
    let ctx = FilterContext::new(&interner, &refs);
    let mut map = new_map();
    map.insert(
        interner.touch_ind("amount").unwrap().into_key(),
        InnerValue::Dec("1.50".parse().unwrap()),
    );
    let record = InnerValue::Map(map);
    let filter = Filter::In {
        field: FieldTarget::Source(id_path(&interner, &["amount"])),
        values: vec![FilterValue::String("1.50".into())],
    };
    assert!(compile_filter(&filter, &interner).matches(&record, &ctx));
}

fn one_scalar_ref(value: QueryValue) -> (TMap<OpSlot, QueryResult>, FilterValue) {
    let mut refs = new_map();
    refs.insert(
        OpSlot(0),
        QueryResult::records_only(vec![QueryRecord::Direct(value)]),
    );
    (
        refs,
        FilterValue::query_ref_with_path(OpSlot(0), vec![NavStep::Index(0)]),
    )
}

fn decimal_collection_record(interner: &Interner, is_set: bool, is_decimal: bool) -> InnerValue {
    let item = if is_decimal {
        InnerValue::Dec("1.50".parse().unwrap())
    } else {
        InnerValue::Str("1.50".into())
    };
    let collection = if is_set {
        let mut set = new_set();
        set.insert(item);
        InnerValue::Set(set)
    } else {
        InnerValue::List(vec![item])
    };
    let mut map = new_map();
    map.insert(interner.touch_ind("items").unwrap().into_key(), collection);
    InnerValue::Map(map)
}

#[test]
fn dynamic_in_matches_decimal_and_text_in_both_directions_via_index_refs() {
    let interner = Interner::new();
    let field = FieldTarget::Source(id_path(&interner, &["probe"]));
    let cases = [
        (
            InnerValue::Dec("1.50".parse().unwrap()),
            QueryValue::Str("1.50".into()),
        ),
        (
            InnerValue::Str("1.50".into()),
            QueryValue::Dec("1.50".parse().unwrap()),
        ),
    ];
    for (probe, required) in cases {
        let (refs, index_ref) = one_scalar_ref(required);
        let ctx = FilterContext::new(&interner, &refs);
        let mut map = new_map();
        map.insert(interner.touch_ind("probe").unwrap().into_key(), probe);
        let filter = Filter::In {
            field: field.clone(),
            values: vec![index_ref],
        };
        assert!(compile_filter(&filter, &interner).matches(&InnerValue::Map(map), &ctx));
    }
}

#[test]
fn dynamic_and_static_contains_variants_match_decimal_text_in_both_directions() {
    let interner = Interner::new();
    for is_set in [false, true] {
        let decimal_record = decimal_collection_record(&interner, is_set, true);
        let no_refs = empty_refs();
        let no_ref_ctx = FilterContext::new(&interner, &no_refs);
        let static_filters = [
            Filter::Contains {
                field: FieldTarget::Source(id_path(&interner, &["items"])),
                value: FilterValue::String("1.50".into()),
            },
            Filter::ContainsAny {
                field: FieldTarget::Source(id_path(&interner, &["items"])),
                values: vec![FilterValue::String("1.50".into())],
            },
            Filter::ContainsAll {
                field: FieldTarget::Source(id_path(&interner, &["items"])),
                values: vec![FilterValue::String("1.50".into())],
            },
        ];
        for filter in static_filters {
            assert!(
                compile_filter(&filter, &interner).matches(&decimal_record, &no_ref_ctx),
                "typed Dec item with static text requirement, set={is_set}"
            );
        }

        for (is_decimal_item, required) in [
            (true, QueryValue::Str("1.50".into())),
            (false, QueryValue::Dec("1.50".parse().unwrap())),
        ] {
            let record = decimal_collection_record(&interner, is_set, is_decimal_item);
            let (refs, index_ref) = one_scalar_ref(required);
            let ctx = FilterContext::new(&interner, &refs);
            let dynamic_filters = [
                Filter::Contains {
                    field: FieldTarget::Source(id_path(&interner, &["items"])),
                    value: index_ref.clone(),
                },
                Filter::ContainsAny {
                    field: FieldTarget::Source(id_path(&interner, &["items"])),
                    values: vec![index_ref.clone()],
                },
                Filter::ContainsAll {
                    field: FieldTarget::Source(id_path(&interner, &["items"])),
                    values: vec![index_ref],
                },
            ];
            for filter in dynamic_filters {
                assert!(
                    compile_filter(&filter, &interner).matches(&record, &ctx),
                    "dynamic decimal/text membership: set={is_set}, decimal_item={is_decimal_item}"
                );
            }
        }
    }
}

fn decimal_text_collection_record(interner: &Interner, is_set: bool, texts: &[&str]) -> InnerValue {
    let items = texts
        .iter()
        .map(|text| InnerValue::Str((*text).into()))
        .collect::<Vec<_>>();
    let collection = if is_set {
        InnerValue::Set(items.into_iter().collect())
    } else {
        InnerValue::List(items)
    };
    let mut map = new_map();
    map.insert(interner.touch_ind("items").unwrap().into_key(), collection);
    InnerValue::Map(map)
}

fn decimal_reference_rows(values: &[&str]) -> TMap<OpSlot, QueryResult> {
    let rows = values
        .iter()
        .map(|text| {
            QueryRecord::Direct(QueryValue::Map({
                let mut row = new_map();
                row.insert("value".into(), QueryValue::Dec(text.parse().unwrap()));
                row
            }))
        })
        .collect();
    let mut refs = new_map();
    refs.insert(OpSlot(0), QueryResult::records_only(rows));
    refs
}

/// Red before: the column path dropped a row without the value, so a requirement
/// that is not there counted as met.
#[test]
fn contains_all_is_not_met_by_a_column_with_absent_values() {
    let interner = Interner::new();
    let row = |value: Option<&str>| {
        let mut row = new_map();
        if let Some(text) = value {
            row.insert("value".into(), QueryValue::Dec(text.parse().unwrap()));
        }
        QueryRecord::Direct(QueryValue::Map(row))
    };
    let reference = FilterValue::query_ref_with_path(
        OpSlot(0),
        vec![NavStep::All, NavStep::Field(fid(&interner, "value"))],
    );
    let record = decimal_text_collection_record(&interner, false, &["1.50"]);
    for (rows, all, any) in [
        (vec![row(Some("1.5"))], true, true),
        (vec![row(Some("1.5")), row(None)], false, true),
        (vec![row(None), row(None)], false, false),
        // No requirement at all.
        (Vec::new(), true, false),
    ] {
        let count = rows.len();
        let mut refs: TMap<OpSlot, QueryResult> = new_map();
        refs.insert(OpSlot(0), QueryResult::records_only(rows));
        let ctx = FilterContext::new(&interner, &refs);
        let field = FieldTarget::Source(id_path(&interner, &["items"]));
        let values = vec![reference.clone()];
        let filter = Filter::ContainsAll {
            field: field.clone(),
            values: values.clone(),
        };
        let found = compile_filter(&filter, &interner).matches(&record, &ctx);
        assert_eq!(found, all, "ContainsAll, {count} rows");
        let filter = Filter::ContainsAny { field, values };
        let found = compile_filter(&filter, &interner).matches(&record, &ctx);
        assert_eq!(found, any, "ContainsAny, {count} rows");
    }
}

/// However many decimals the column has, the text is parsed once.
#[test]
fn a_text_is_parsed_once_for_a_column_of_many_decimals() {
    let interner = Interner::new();
    let refs = decimal_reference_rows(&["1", "2", "3.5", "4"]);
    let ctx = FilterContext::new(&interner, &refs);
    let filter = Filter::In {
        field: FieldTarget::Source(id_path(&interner, &["probe"])),
        values: vec![FilterValue::query_ref_with_path(
            OpSlot(0),
            vec![NavStep::All, NavStep::Field(fid(&interner, "value"))],
        )],
    };
    let node = compile_filter(&filter, &interner);
    let mut map = new_map();
    map.insert(
        interner.touch_ind("probe").unwrap().into_key(),
        InnerValue::Str("9.5".into()),
    );
    reset_text_parses();
    assert!(!node.matches(&InnerValue::Map(map), &ctx));
    assert_eq!(text_parses(), 1);
}

#[test]
fn dynamic_contains_any_all_decimal_text_refs_match_list_and_set() {
    let interner = Interner::new();
    for is_set in [false, true] {
        let record = decimal_text_collection_record(&interner, is_set, &["1.50"]);
        for step in [NavStep::Index(0), NavStep::All] {
            let refs = decimal_reference_rows(&["1.5"]);
            let ctx = FilterContext::new(&interner, &refs);
            let reference = FilterValue::query_ref_with_path(
                OpSlot(0),
                vec![step, NavStep::Field(fid(&interner, "value"))],
            );
            let any = Filter::ContainsAny {
                field: FieldTarget::Source(id_path(&interner, &["items"])),
                values: vec![reference.clone()],
            };
            let all = Filter::ContainsAll {
                field: FieldTarget::Source(id_path(&interner, &["items"])),
                values: vec![reference],
            };
            assert!(
                compile_filter(&any, &interner).matches(&record, &ctx),
                "dynamic ContainsAny: set={is_set}, step={step:?}"
            );
            assert!(
                compile_filter(&all, &interner).matches(&record, &ctx),
                "dynamic ContainsAll: set={is_set}, step={step:?}"
            );
        }

        let refs = decimal_reference_rows(&["1.5", "2"]);
        let ctx = FilterContext::new(&interner, &refs);
        let reference = FilterValue::query_ref_with_path(
            OpSlot(0),
            vec![NavStep::All, NavStep::Field(fid(&interner, "value"))],
        );
        let any = Filter::ContainsAny {
            field: FieldTarget::Source(id_path(&interner, &["items"])),
            values: vec![reference.clone()],
        };
        let all = Filter::ContainsAll {
            field: FieldTarget::Source(id_path(&interner, &["items"])),
            values: vec![reference],
        };
        let partial_record = decimal_text_collection_record(&interner, is_set, &["1.50"]);
        assert!(
            compile_filter(&any, &interner).matches(&partial_record, &ctx),
            "multirow decimal All ContainsAny: set={is_set}"
        );
        assert!(
            !compile_filter(&all, &interner).matches(&partial_record, &ctx),
            "multirow decimal All ContainsAll requires every referenced decimal: set={is_set}"
        );

        let complete_record = decimal_text_collection_record(&interner, is_set, &["1.50", "2"]);
        assert!(
            compile_filter(&any, &interner).matches(&complete_record, &ctx),
            "multirow decimal All ContainsAny with all values: set={is_set}"
        );
        assert!(
            compile_filter(&all, &interner).matches(&complete_record, &ctx),
            "multirow decimal All ContainsAll with all values: set={is_set}"
        );
    }
}

#[test]
fn output_in_rejects_equal_container_values_for_index_and_all_refs() {
    let interner = Interner::new();
    let record = InnerValue::Map(new_map());
    let containers = [
        QueryValue::List(vec![QueryValue::Int(1)]),
        QueryValue::Map({
            let mut map = new_map();
            map.insert("value".into(), QueryValue::Int(1));
            map
        }),
        QueryValue::Set({
            let mut set = new_set();
            set.insert(QueryValue::Int(1));
            set
        }),
    ];

    for container in containers {
        let refs = {
            let mut refs = new_map();
            refs.insert(
                OpSlot(0),
                QueryResult::records_only(vec![QueryRecord::Direct(QueryValue::Map({
                    let mut row = new_map();
                    row.insert("value".into(), container.clone());
                    row
                }))]),
            );
            refs
        };
        let mut slots: TMap<u64, QueryValue> = new_map();
        slots.insert(0, container.clone());
        let ctx = FilterContext::new(&interner, &refs).with_slot_values(&slots);

        for step in [NavStep::Index(0), NavStep::All] {
            let reference = FilterValue::query_ref_with_path(
                OpSlot(0),
                vec![step, NavStep::Field(fid(&interner, "value"))],
            );
            let in_filter = Filter::In {
                field: FieldTarget::Output(OutputSlot(0)),
                values: vec![reference.clone()],
            };
            let not_in_filter = Filter::NotIn {
                field: FieldTarget::Output(OutputSlot(0)),
                values: vec![reference],
            };
            assert!(
                !compile_filter(&in_filter, &interner).matches(&record, &ctx),
                "container membership must not use container equality: {container:?}, {step:?}"
            );
            assert!(
                compile_filter(&not_in_filter, &interner).matches(&record, &ctx),
                "NOT IN container must negate rejected membership: {container:?}, {step:?}"
            );
        }
    }
}

#[test]
fn contains_any_all_int_disjoint_miss_skips_exact_scan() {
    let interner = Interner::new();
    let mut map = new_map();
    let k = interner.touch_ind("tags").unwrap().into_key();
    map.insert(
        k,
        InnerValue::List(vec![
            InnerValue::Int(100),
            InnerValue::Int(200),
            InnerValue::Int(300),
        ]),
    );
    let record = InnerValue::Map(map);
    let refs = empty_refs();
    let ctx = FilterContext::new(&interner, &refs);

    let filter = Filter::ContainsAny {
        field: FieldTarget::Source(id_path(&interner, &["tags"])),
        values: (0i64..16).map(FilterValue::Int).collect(),
    };
    let node = compile_filter(&filter, &interner);
    reset_exact_numeric_scans();
    assert!(
        !node.matches(&record, &ctx),
        "disjoint integer lists must NOT match $contains_any [0..16]"
    );
    assert_eq!(
        exact_numeric_scans(),
        0,
        "an all-Int set with no Dec/Big member must skip the exact-numeric fallback scan"
    );
}
