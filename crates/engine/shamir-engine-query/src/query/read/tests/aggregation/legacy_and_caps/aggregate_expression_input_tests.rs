//! Strict aggregate expression inputs and loud legacy wrappers — numeric DTOs.

use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc,
};
use std::time::Duration;

use bytes::Bytes;
use num_bigint::BigInt;
use rust_decimal::Decimal;
use shamir_funclib::registry::FnEntry;
use shamir_funclib::scalar_resolver::{ScalarResolver, UserScalarLayer};
use shamir_query_types::filter::{Cond, Filter, FilterExpr, FilterExprOp, FilterValue};
use shamir_query_types::read::{
    AggFunc, AggregateField, BindingSlot, FieldId, FieldTarget, GroupBy, IdPath, OpSlot,
    OutputSlot, Select, SelectItem,
};
use shamir_storage::error::DbError;
use shamir_types::codecs::interned::query_value_to_inner;
use shamir_types::core::interner::Interner;
use shamir_types::types::common::new_map_wc;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::QueryValue;

use crate::query::filter::FilterContext;
use crate::query::read::aggregate::{
    apply_aggregate_all, apply_aggregate_all_with_context, apply_group_by, try_apply_group_by,
};
use crate::query::read::order::apply_order_by_qv;
use crate::query::read::tests::query_results::select_order_page::helpers::{
    empty_slot_keys, field_path, order_asc, sel_agg,
};

fn selection(items: impl IntoIterator<Item = SelectItem>) -> Select {
    Select {
        items: items.into_iter().collect(),
        distinct: false,
    }
}

/// Field id for a test field name (ids start at 1).
fn fid(interner: &Interner, name: &str) -> u64 {
    interner.touch_ind(name).unwrap().into_key().id()
}

/// `$ref` to a one-segment source path.
fn col(interner: &Interner, name: &str) -> FilterValue {
    FilterValue::FieldRef {
        path: FieldTarget::Source(
            IdPath::new(vec![FieldId::new(fid(interner, name)).unwrap()]).unwrap(),
        ),
    }
}

/// Numeric literal.
fn lit_int(v: i64) -> FilterValue {
    FilterValue::Int(v)
}

fn lit_str(v: &str) -> FilterValue {
    FilterValue::String(v.to_string())
}

fn lit_f64(v: f64) -> FilterValue {
    FilterValue::Float(v)
}

/// `$expr` binary arithmetic over resolved operands.
fn binop(op: FilterExprOp, left: FilterValue, right: FilterValue) -> FilterValue {
    FilterValue::Expr {
        expr: FilterExpr::new(op, vec![left, right]),
    }
}

/// `$param` over one binding slot.
fn param(slot: u64) -> FilterValue {
    FilterValue::Param {
        slot: BindingSlot(slot),
    }
}

/// `$cond` ternary.
fn cond(condition: Filter, then: FilterValue, or_else: FilterValue) -> FilterValue {
    FilterValue::Cond {
        cond: Box::new(Cond::new(condition, then, or_else)),
    }
}

/// `v == n` over the numeric source path.
fn eq_v(interner: &Interner, n: i64) -> Filter {
    Filter::Eq {
        field: FieldTarget::Source(
            IdPath::new(vec![FieldId::new(fid(interner, "v")).unwrap()]).unwrap(),
        ),
        value: lit_int(n),
    }
}

/// Aggregate over an expression input (`field: All` → derived label is the
/// bare function name, e.g. `sum`). An optional `label_field` overrides the
/// label's path member (value source stays `input`).
fn agg_over(
    func: AggFunc,
    input: FilterValue,
    interner: &Interner,
    label_field: Option<&str>,
    slot: u64,
) -> SelectItem {
    let field = match label_field {
        Some(name) => AggregateField::Field(
            IdPath::new(vec![FieldId::new(fid(interner, name)).unwrap()]).unwrap(),
        ),
        None => AggregateField::All,
    };
    SelectItem::Aggregate {
        func,
        field,
        input: Some(input),
        alias: OutputSlot(slot),
        distinct: false,
    }
}

/// Library aggregate over an expression input (label = bare name).
fn agg_fn_over(name: &str, input: FilterValue, slot: u64) -> SelectItem {
    SelectItem::AggregateFn {
        name: name.to_string(),
        field: AggregateField::All,
        input: Some(input),
        args: vec![],
        alias: OutputSlot(slot),
        distinct: false,
    }
}

/// Library aggregate over a field with constant arguments.
fn agg_fn_field_args(
    interner: &Interner,
    name: &str,
    field_name: &str,
    args: Vec<FilterValue>,
    slot: u64,
) -> SelectItem {
    SelectItem::AggregateFn {
        name: name.to_string(),
        field: AggregateField::Field(
            IdPath::new(vec![FieldId::new(fid(interner, field_name)).unwrap()]).unwrap(),
        ),
        input: None,
        args,
        alias: OutputSlot(slot),
        distinct: false,
    }
}

fn rows(interner: &Interner, values: &[QueryValue]) -> Vec<(RecordId, Bytes)> {
    values
        .iter()
        .map(|value| {
            let mut record = new_map_wc(1);
            record.insert("v".to_string(), value.clone());
            let inner = query_value_to_inner(&QueryValue::Map(record), interner).unwrap();
            (RecordId::new(), inner.to_bytes().unwrap())
        })
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn aggregate_argon_input_keeps_worker_live() {
    let ticker = Arc::new(AtomicU64::new(0));
    let ticks = Arc::clone(&ticker);
    let ticker_task = tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_millis(1)).await;
            ticks.fetch_add(1, Ordering::Relaxed);
        }
    });
    let result = tokio::spawn(async move {
        let layer = Arc::new(UserScalarLayer::new());
        layer.register(
            "crypto/argon2id",
            FnEntry::pure(
                move |_| {
                    crate::assert_ticker_progress(&ticker);
                    Ok(QueryValue::Int(1))
                },
                0,
                Some(0),
            ),
        );
        let interner = Interner::default();
        let refs = new_map_wc(0);
        let ctx = FilterContext::new(&interner, &refs).with_scalars(ScalarResolver::new(layer));
        let records = rows(&interner, &[QueryValue::Int(3)]);
        let select = selection([agg_over(
            AggFunc::Sum,
            FilterValue::FnCall {
                call: shamir_query_types::filter::FnCall::complex(
                    "crypto/argon2id".to_string(),
                    vec![],
                ),
            },
            &interner,
            None,
            0,
        )]);
        let result = apply_aggregate_all_with_context(&records, &select, &interner, &ctx).unwrap();
        assert_eq!(result[0].get("sum"), Some(&QueryValue::Int(1)));
    })
    .await;
    ticker_task.abort();
    let _ = ticker_task.await;
    result.unwrap();
}

#[test]
fn aggregate_large_numeric_inputs_are_order_independent() {
    let interner = Interner::default();
    let refs = new_map_wc(0);
    let ctx = FilterContext::new(&interner, &refs);
    let group = GroupBy {
        fields: vec![field_path(&interner, &["missing"])],
        having: None,
        output_slots: vec![OutputSlot(99)],
    };
    for (name, a, b) in [
        ("avg", 2., 1e100),
        ("sum", 7e28, 5e28),
        ("range", -5e28, 5e28),
        ("variance", 0., 1e15),
        ("stddev", 0., 1e15),
    ] {
        for pair in [[a, b], [b, a]] {
            let records = rows(&interner, &pair.map(QueryValue::F64));
            for item in [
                agg_fn_field_args(&interner, name, "v", vec![], 0),
                agg_fn_over(name, col(&interner, "v"), 0),
            ] {
                let select = selection([item]);
                for result in [
                    apply_aggregate_all_with_context(&records, &select, &interner, &ctx),
                    try_apply_group_by(&records, &group, &select, &interner, &ctx),
                ] {
                    let error = result.unwrap_err();
                    assert!(
                        matches!(&error, DbError::Function(message) if message.contains("out_of_range")),
                        "{error:?}"
                    );
                }
            }
        }
    }

    let records = rows(
        &interner,
        &[
            QueryValue::Int(1),
            QueryValue::Str("skip".into()),
            QueryValue::Int(2),
        ],
    );
    let select = selection([agg_fn_field_args(&interner, "avg", "v", vec![], 0)]);
    let expected = QueryValue::Dec(Decimal::new(15, 1));
    let plain = apply_aggregate_all_with_context(&records, &select, &interner, &ctx).unwrap();
    assert_eq!(plain[0].get("avg_v"), Some(&expected));
    let grouped = try_apply_group_by(&records, &group, &select, &interner, &ctx).unwrap();
    assert_eq!(grouped[0].get("avg_v"), Some(&expected));
    let select = selection([agg_fn_over("avg", col(&interner, "v"), 0)]);
    let error = apply_aggregate_all_with_context(&records, &select, &interner, &ctx).unwrap_err();
    assert!(
        matches!(&error, DbError::Function(message) if message.contains("type_mismatch")),
        "{error:?}"
    );
}

/// NULL inputs do not count or poison extrema; missing fields are NULL.
#[test]
fn null_expression_results_are_skipped_and_empty_identities_are_precise() {
    let interner = Interner::default();
    let refs = new_map_wc(0);
    let ctx = FilterContext::new(&interner, &refs);
    let select = selection([
        agg_over(AggFunc::Sum, col(&interner, "v"), &interner, None, 0), // sum
        agg_over(AggFunc::Avg, col(&interner, "v"), &interner, None, 1), // avg
        agg_over(AggFunc::Min, col(&interner, "v"), &interner, None, 2), // min
        agg_over(AggFunc::Max, col(&interner, "v"), &interner, None, 3), // max
        agg_over(AggFunc::Count, col(&interner, "v"), &interner, None, 4), // count
        // SUM(v * 2): value source is the expression; the label path member
        // keeps `v` so the derived label `sum_v` stays distinct from `sum`.
        agg_over(
            AggFunc::Sum,
            binop(FilterExprOp::Mul, col(&interner, "v"), lit_int(2)),
            &interner,
            Some("v"),
            5,
        ), // sum_v
        agg_over(
            AggFunc::Count,
            col(&interner, "missing"),
            &interner,
            Some("missing"),
            6,
        ), // count_missing
    ]);
    let records = rows(
        &interner,
        &[QueryValue::Null, QueryValue::Int(2), QueryValue::Int(4)],
    );
    let result = apply_aggregate_all_with_context(&records, &select, &interner, &ctx).unwrap();
    assert_eq!(result.len(), 1);
    for (key, expected) in [
        ("sum", QueryValue::Int(6)),
        ("avg", QueryValue::F64(3.0)),
        ("min", QueryValue::Int(2)),
        ("max", QueryValue::Int(4)),
        ("count", QueryValue::Int(2)),
        ("sum_v", QueryValue::Int(12)),
        ("count_missing", QueryValue::Int(0)),
    ] {
        assert_eq!(result[0].get(key), Some(&expected), "{key}");
    }
    for records in [Vec::new(), rows(&interner, &[QueryValue::Null])] {
        let result = apply_aggregate_all_with_context(&records, &select, &interner, &ctx).unwrap();
        for key in ["sum", "count", "sum_v", "count_missing"] {
            assert_eq!(result[0].get(key), Some(&QueryValue::Int(0)), "{key}");
        }
        for key in ["avg", "min", "max"] {
            assert_eq!(result[0].get(key), Some(&QueryValue::Null), "{key}");
        }
    }
}

/// Both fallible paths reject nonnumeric inputs, failed expressions, missing
/// execution bindings and scalar-function errors instead of skipping them.
#[test]
fn expression_errors_are_typed_grouped_and_ungrouped() {
    let interner = Interner::default();
    let refs = new_map_wc(0);
    let ctx = FilterContext::new(&interner, &refs);
    let records = rows(&interner, &[QueryValue::Int(3)]);
    let group_by = GroupBy {
        fields: vec![IdPath::new(vec![FieldId::new(fid(&interner, "v")).unwrap()]).unwrap()],
        having: None,
        output_slots: vec![OutputSlot(7)],
    };
    let m_id = fid(&interner, "m");
    for (input, code) in [
        (lit_str("bad"), "type_mismatch"),
        (
            binop(FilterExprOp::Mul, col(&interner, "v"), lit_str("bad")),
            "type_mismatch",
        ),
        (
            binop(FilterExprOp::Div, col(&interner, "v"), lit_int(0)),
            "agg_input_expression_error",
        ),
        (param(0), "agg_input_unresolved"),
        (
            FilterValue::query_ref_with_path(
                OpSlot(9),
                vec![
                    shamir_query_types::read::NavStep::Index(0),
                    shamir_query_types::read::NavStep::Field(FieldId::new(m_id).unwrap()),
                ],
            ),
            "agg_input_unresolved",
        ),
    ] {
        let select = selection([agg_over(AggFunc::Sum, input, &interner, None, 0)]);
        for error in [
            apply_aggregate_all_with_context(&records, &select, &interner, &ctx).unwrap_err(),
            try_apply_group_by(&records, &group_by, &select, &interner, &ctx).unwrap_err(),
        ] {
            assert!(
                matches!(&error, DbError::Validation(actual) if actual == code),
                "{error:?}",
            );
        }
    }
    let select = selection([agg_over(
        AggFunc::Sum,
        FilterValue::FnCall {
            call: shamir_query_types::filter::FnCall::complex(
                "missing/function".to_string(),
                vec![],
            ),
        },
        &interner,
        None,
        0,
    )]);
    let error = apply_aggregate_all_with_context(&records, &select, &interner, &ctx).unwrap_err();
    assert!(matches!(&error, DbError::Function(_)), "{error:?}");
}

/// Mixed incomparable extrema must not silently retain the first row.
#[test]
fn expression_extrema_reject_incomparable_types() {
    let interner = Interner::default();
    let refs = new_map_wc(0);
    let ctx = FilterContext::new(&interner, &refs);
    let records = rows(
        &interner,
        &[QueryValue::Int(3), QueryValue::Str("bad".into())],
    );
    for func in [AggFunc::Min, AggFunc::Max] {
        let error = apply_aggregate_all_with_context(
            &records,
            &selection([agg_over(func, col(&interner, "v"), &interner, None, 0)]),
            &interner,
            &ctx,
        )
        .unwrap_err();
        assert!(
            matches!(&error, DbError::Validation(code) if code == "type_mismatch"),
            "{error:?}",
        );
    }
}

#[test]
fn binary_extrema_match_order_by_for_field_expression_and_grouping() {
    let interner = Interner::default();
    let refs = new_map_wc(0);
    let ctx = FilterContext::new(&interner, &refs);
    let lower = QueryValue::Bin(vec![]);
    let middle = QueryValue::Bin(vec![1, 2]);
    let upper = QueryValue::Bin(vec![1, 2, 0]);
    for values in [
        vec![upper.clone(), middle.clone(), lower.clone()],
        vec![lower.clone(), middle.clone(), upper.clone()],
    ] {
        let records = rows(&interner, &values);
        let select = selection([
            sel_agg(AggFunc::Min, fid(&interner, "v"), 0),
            sel_agg(AggFunc::Max, fid(&interner, "v"), 1),
            agg_over(AggFunc::Min, col(&interner, "v"), &interner, None, 2),
            agg_over(AggFunc::Max, col(&interner, "v"), &interner, None, 3),
        ]);
        let group = GroupBy {
            fields: vec![field_path(&interner, &["missing"])],
            having: None,
            output_slots: vec![OutputSlot(99)],
        };
        let plain = apply_aggregate_all_with_context(&records, &select, &interner, &ctx).unwrap();
        let grouped = try_apply_group_by(&records, &group, &select, &interner, &ctx).unwrap();
        for result in [&plain[0], &grouped[0]] {
            for key in ["min_v", "min"] {
                assert_eq!(result.get(key), Some(&lower), "{key}");
            }
            for key in ["max_v", "max"] {
                assert_eq!(result.get(key), Some(&upper), "{key}");
            }
        }

        let mut sorted = values
            .iter()
            .map(|value| {
                let mut map = new_map_wc(1);
                map.insert("v".to_string(), value.clone());
                QueryValue::Map(map)
            })
            .collect::<Vec<_>>();
        apply_order_by_qv(
            &mut sorted,
            &order_asc(&interner, "v"),
            &interner,
            &empty_slot_keys(),
        );
        assert_eq!(
            sorted.first().and_then(|value| value.get("v")),
            Some(&lower)
        );
        assert_eq!(sorted.last().and_then(|value| value.get("v")), Some(&upper));
    }
}

/// bool_or rejects integers at accumulate(), not at input evaluation.
#[test]
fn funclib_expression_accumulate_errors_are_not_swallowed() {
    let interner = Interner::default();
    let refs = new_map_wc(0);
    let ctx = FilterContext::new(&interner, &refs);
    let records = rows(&interner, &[QueryValue::Int(3)]);
    let select = selection([agg_fn_over("bool_or", col(&interner, "v"), 0)]);
    let error = apply_aggregate_all_with_context(&records, &select, &interner, &ctx).unwrap_err();
    assert!(
        matches!(&error, DbError::Function(message) if message.contains("type_mismatch")),
        "{error:?}",
    );
}

/// Selected branches are strict; unselected missing bindings are not evaluated.
#[test]
fn conditional_scalar_inputs_evaluate_only_the_selected_branch() {
    let interner = Interner::default();
    let refs = new_map_wc(0);
    let mut params = new_map_wc(1);
    params.insert(0u64, QueryValue::Int(99));
    let ctx = FilterContext::new(&interner, &refs).with_params(&params);
    let records = rows(&interner, &[QueryValue::Int(-3), QueryValue::Int(2)]);
    let select = selection([agg_over(
        AggFunc::Sum,
        cond(
            eq_v(&interner, -3),
            FilterValue::FnCall {
                call: shamir_query_types::filter::FnCall::complex(
                    "cast/to_int".to_string(),
                    vec![FilterValue::FnCall {
                        call: shamir_query_types::filter::FnCall::complex(
                            "math/abs".to_string(),
                            vec![col(&interner, "v")],
                        ),
                    }],
                ),
            },
            cond(eq_v(&interner, 2), col(&interner, "v"), param(0)),
        ),
        &interner,
        None,
        0,
    )]);
    let result = apply_aggregate_all_with_context(&records, &select, &interner, &ctx).unwrap();
    assert_eq!(result[0].get("sum"), Some(&QueryValue::Int(5)));
}

/// Stored Int/F64 inputs agree with field SUM; typed Big/Dec parameters
/// retain exact lanes and promote only for genuinely fractional values.
#[test]
fn expression_sum_preserves_numeric_accumulator_lanes() {
    let interner = Interner::default();
    let refs = new_map_wc(0);
    let ctx = FilterContext::new(&interner, &refs);
    let select = selection([agg_over(
        AggFunc::Sum,
        col(&interner, "v"),
        &interner,
        None,
        0,
    )]);
    for (values, expected) in [
        (
            vec![QueryValue::Int(i64::MAX), QueryValue::Int(1)],
            QueryValue::Big(BigInt::from(i64::MAX) + 1),
        ),
        (
            vec![
                QueryValue::Int(i64::MAX),
                QueryValue::Int(2),
                QueryValue::Int(1),
            ],
            QueryValue::Big(BigInt::from(i64::MAX) + 3),
        ),
        (
            vec![QueryValue::Int(2), QueryValue::F64(1.5)],
            QueryValue::F64(3.5),
        ),
    ] {
        let records = rows(&interner, &values);
        let result = apply_aggregate_all_with_context(&records, &select, &interner, &ctx).unwrap();
        assert_eq!(result[0].get("sum"), Some(&expected));
        let field_select = selection([shamir_query_types::read::SelectItem::Aggregate {
            func: AggFunc::Sum,
            field: AggregateField::Field(
                IdPath::new(vec![FieldId::new(fid(&interner, "v")).unwrap()]).unwrap(),
            ),
            input: None,
            alias: OutputSlot(0),
            distinct: false,
        }]);
        let field_result =
            apply_aggregate_all_with_context(&records, &field_select, &interner, &ctx).unwrap();
        // A field aggregate's derived label is func + "_" + field spelling.
        assert_eq!(field_result[0].get("sum_v"), Some(&expected));
        // Same accumulated value behind the expression and field labels.
        assert_eq!(result[0].get("sum"), field_result[0].get("sum_v"));
    }

    // Parameters bypass the lossy storage encoding, so these exercise the
    // actual typed Big/Dec accumulator arms, not numeric-looking strings.
    let records = rows(
        &interner,
        &[QueryValue::Int(0), QueryValue::Int(1), QueryValue::Int(2)],
    );
    for (first, second, third, expected) in [
        (
            QueryValue::Big(BigInt::from(i64::MAX)),
            QueryValue::Dec(Decimal::new(2, 0)),
            QueryValue::Int(1),
            QueryValue::Big(BigInt::from(i64::MAX) + 3),
        ),
        (
            QueryValue::Int(2),
            QueryValue::Dec(Decimal::new(15, 1)),
            QueryValue::Null,
            QueryValue::F64(3.5),
        ),
    ] {
        let mut params = new_map_wc(3);
        params.insert(0u64, first);
        params.insert(1u64, second);
        params.insert(2u64, third);
        let ctx = FilterContext::new(&interner, &refs).with_params(&params);
        let select = selection([agg_over(
            AggFunc::Sum,
            cond(
                eq_v(&interner, 0),
                param(0),
                cond(eq_v(&interner, 1), param(1), param(2)),
            ),
            &interner,
            None,
            0,
        )]);
        let result = apply_aggregate_all_with_context(&records, &select, &interner, &ctx).unwrap();
        assert_eq!(result[0].get("sum"), Some(&expected));
    }
}

#[test]
fn aggregate_all_wrapper_returns_aggregate_error() {
    let interner = Interner::default();
    let select = selection([agg_fn_field_args(
        &interner,
        "percentile",
        "v",
        vec![lit_f64(2.0)],
        0,
    )]);
    let error =
        apply_aggregate_all(&[], &select, &interner, ScalarResolver::builtins_only()).unwrap_err();
    assert!(matches!(error, DbError::Validation(_)));
}

#[test]
fn group_by_wrapper_returns_aggregate_error() {
    let interner = Interner::default();
    let refs = new_map_wc(0);
    let ctx = FilterContext::new(&interner, &refs);
    let select = selection([agg_fn_field_args(
        &interner,
        "percentile",
        "v",
        vec![lit_f64(2.0)],
        0,
    )]);
    let error = apply_group_by(
        &[],
        &GroupBy {
            fields: vec![IdPath::new(vec![FieldId::new(fid(&interner, "v")).unwrap()]).unwrap()],
            having: None,
            output_slots: vec![OutputSlot(0)],
        },
        &select,
        &interner,
        &ctx,
    )
    .unwrap_err();
    assert!(matches!(error, DbError::Validation(_)));
}

/// #2599: with a transaction-local interner overlay the `$cond` condition
/// of an aggregate input was recompiled on EVERY row (overlay mode
/// bypassed every `$cond` cache). Compilation is ID-native, so the
/// prepared plan-local cache serves overlay mode too: one query over any
/// number of rows compiles the condition exactly once.
#[test]
fn overlay_cond_input_compiles_once_per_query() {
    crate::query::filter::compile::reset_test_cond_compiles();
    let interner = Interner::default();
    let refs = new_map_wc(0);
    let overlay = scc::HashMap::with_hasher(shamir_collections::THasher::default());
    overlay
        .insert_sync("v".to_string(), fid(&interner, "v"))
        .unwrap();
    let ctx = FilterContext::new(&interner, &refs).with_read_overlay(&overlay);
    let select = selection([agg_over(
        AggFunc::Sum,
        cond(eq_v(&interner, 2), lit_int(10), lit_int(100)),
        &interner,
        None,
        0,
    )]);
    let mut values = Vec::new();
    for index in 0..100 {
        values.push(QueryValue::Int(if index % 2 == 0 { 2 } else { 1 }));
    }
    let records = rows(&interner, &values);
    let result = apply_aggregate_all_with_context(&records, &select, &interner, &ctx).unwrap();
    // 50 rows take the `then` branch (10), 50 the `or_else` branch (100).
    assert_eq!(result[0].get("sum"), Some(&QueryValue::Int(5500)));
    assert_eq!(
        crate::query::filter::compile::test_cond_compiles(),
        1,
        "overlay $cond must compile once per query, not once per row",
    );
}

/// #2599 (grouped scalar projections): a `$cond` nested in a
/// `SelectItem::Function` argument was recompiled for EVERY DISTINCT group —
/// each group's first-row evaluation built its own `$cond` caches. The
/// projection arguments are now prescanned once at query scope
/// (`AggregateScan::new`), so one grouped query over any number of groups
/// compiles the condition exactly once, and every group still gets its own
/// projection result.
#[test]
fn grouped_function_projection_cond_compiles_once_per_query() {
    crate::query::filter::compile::reset_test_cond_compiles();
    let interner = Interner::default();
    let refs = new_map_wc(0);
    let ctx = FilterContext::new(&interner, &refs).with_scalars(ScalarResolver::builtins_only());
    let group_by = GroupBy {
        fields: vec![IdPath::new(vec![FieldId::new(fid(&interner, "v")).unwrap()]).unwrap()],
        having: None,
        output_slots: vec![OutputSlot(0)],
    };
    // One row per DISTINCT group; the projection takes the `then` branch
    // only in the v == 2 group.
    let mut values = Vec::new();
    for index in 0..8 {
        values.push(QueryValue::Int(index));
    }
    let records = rows(&interner, &values);
    let select = selection(vec![SelectItem::Function {
        name: "strings/upper".to_string(),
        args: vec![cond(eq_v(&interner, 2), lit_str("then"), lit_str("else"))],
        alias: OutputSlot(1),
    }]);
    let result = try_apply_group_by(&records, &group_by, &select, &interner, &ctx).unwrap();
    assert_eq!(result.len(), 8, "eight DISTINCT groups");
    // Groups arrive in key order, but match them by their group key value
    // (`v`) instead of relying on that order.
    let expected = |v: i64| {
        if v == 2 {
            QueryValue::Str("THEN".to_string())
        } else {
            QueryValue::Str("ELSE".to_string())
        }
    };
    for group in &result {
        let v = match group.get("v") {
            Some(QueryValue::Int(v)) => *v,
            other => panic!("group key 'v' missing or not an int: {other:?}"),
        };
        assert_eq!(
            group.get("strings/upper"),
            Some(&expected(v)),
            "group v={v} projection output",
        );
    }
    assert_eq!(
        crate::query::filter::compile::test_cond_compiles(),
        1,
        "grouped $cond projection must compile once per query, not once per group",
    );
}

/// #2599 (HAVING): a `$cond` nested in a HAVING comparison value was
/// recompiled for EVERY group — `row_context` resets the per-row local
/// `$cond` cache, and nothing prescanned the HAVING filter. The HAVING
/// filter is now prescanned once at query scope, so one grouped query over
/// any number of groups compiles it exactly once. The HAVING predicate
/// itself compiles once at query scope, hence the expected total of two.
#[test]
fn having_cond_compiles_once_per_query() {
    let interner = Interner::default();
    let refs = new_map_wc(0);
    let ctx = FilterContext::new(&interner, &refs);
    let group_by = GroupBy {
        fields: vec![IdPath::new(vec![FieldId::new(fid(&interner, "v")).unwrap()]).unwrap()],
        // Keep only the group whose KEY SLOT reads 2, decided by a `$cond`
        // VALUE (1 keeps the group, 0 drops it). Both the `$cond` condition
        // and the outer comparison are SLOT-NATIVE (`FieldTarget::Output`):
        // the group-key slot is 1, deliberately distinct from the CountAll
        // alias slot 0.
        having: Some(Filter::Eq {
            field: FieldTarget::Output(OutputSlot(0)),
            value: cond(
                Filter::Eq {
                    field: FieldTarget::Output(OutputSlot(1)),
                    value: lit_int(2),
                },
                lit_int(1),
                lit_int(0),
            ),
        }),
        output_slots: vec![OutputSlot(1)],
    };
    let select = selection([SelectItem::CountAll {
        alias: OutputSlot(0),
    }]);
    let mut values = Vec::new();
    for index in 0..6 {
        values.push(QueryValue::Int(index));
    }
    let records = rows(&interner, &values);
    crate::query::filter::compile::reset_test_cond_compiles();
    let result = try_apply_group_by(&records, &group_by, &select, &interner, &ctx).unwrap();
    assert_eq!(result.len(), 1, "only the v == 2 group survives HAVING");
    assert_eq!(result[0].get("count"), Some(&QueryValue::Int(1)));
    assert_eq!(result[0].get("v"), Some(&QueryValue::Int(2)));
    // 1 = the HAVING predicate itself (query scope), 1 = its nested `$cond`
    // (prescanned once). Without the prescan the nested condition recompiled
    // once per group (5 extra compiles here).
    assert_eq!(
        crate::query::filter::compile::test_cond_compiles(),
        2,
        "HAVING $cond must compile once per query, not once per group",
    );

    // EMPTY: the grouped finish returns before the HAVING predicate is
    // built, so nothing compiles at all.
    crate::query::filter::compile::reset_test_cond_compiles();
    let empty = try_apply_group_by(&[], &group_by, &select, &interner, &ctx).unwrap();
    assert!(empty.is_empty());
    assert_eq!(crate::query::filter::compile::test_cond_compiles(), 0);

    // ONE group: still exactly the two query-scope compiles.
    crate::query::filter::compile::reset_test_cond_compiles();
    let single = try_apply_group_by(
        &rows(&interner, &[QueryValue::Int(2)]),
        &group_by,
        &select,
        &interner,
        &ctx,
    )
    .unwrap();
    assert_eq!(single.len(), 1);
    assert_eq!(single[0].get("count"), Some(&QueryValue::Int(1)));
    assert_eq!(crate::query::filter::compile::test_cond_compiles(), 2);
}
