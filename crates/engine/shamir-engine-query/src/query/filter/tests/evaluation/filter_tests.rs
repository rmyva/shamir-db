//! Filter construction & wire round-trip tests (numeric grammar).
//!
//! The retired named wire grammar (`{"op":"eq","field":"status"}`) must be
//! refused; every Filter/FilterValue round-trips through the numeric wire
//! codec with `IdPath` field paths and slot/typed operands.

use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_types::mpack;

use shamir_query_types::read::{FieldId, FieldTarget, IdPath};

use crate::query::filter::{
    check_having_filter, check_row_filter, check_rowless_value, compile_filter, try_compile_filter,
    Cond, Filter, FilterExpr, FilterExprOp, FilterNode, FilterValue, FnCall,
};
use shamir_types::core::interner::Interner;

/// A one-segment numeric field path for any nonzero field id.
fn p(id: u64) -> IdPath {
    IdPath::new(vec![FieldId::new(id).unwrap()]).unwrap()
}

/// A one-segment numeric field path for field id 1.
fn path1() -> IdPath {
    p(1)
}

/// Round-trip a Filter through the numeric wire codec.
fn numeric_roundtrip(filter: &Filter) -> Filter {
    let bytes = wire_encode(filter).expect("numeric encode Filter");
    wire_decode(&bytes).expect("numeric decode Filter")
}

/// Round-trip a FilterValue through the numeric wire codec.
fn numeric_value_roundtrip(value: &FilterValue) -> FilterValue {
    let bytes = wire_encode(value).expect("numeric encode FilterValue");
    wire_decode(&bytes).expect("numeric decode FilterValue")
}

#[test]
fn test_filter_eq_roundtrips_numeric_field_path() {
    let filter = Filter::Eq {
        field: FieldTarget::Source(path1()),
        value: FilterValue::String("active".to_string()),
    };
    let back = numeric_roundtrip(&filter);
    assert_eq!(back, filter);
    assert!(matches!(
        back,
        Filter::Eq { ref field, ref value }
            if *field
                == FieldTarget::Source(path1())
                && *value == FilterValue::String("active".to_string())
    ));
}

#[test]
fn test_filter_ne_roundtrips() {
    let filter = Filter::Ne {
        field: FieldTarget::Source(path1()),
        value: FilterValue::Int(42),
    };
    assert_eq!(numeric_roundtrip(&filter), filter);
}

#[test]
fn test_filter_like_pattern_roundtrips() {
    let filter = Filter::Like {
        field: FieldTarget::Source(path1()),
        pattern: "active%".to_string(),
    };
    assert_eq!(numeric_roundtrip(&filter), filter);
}

#[test]
fn test_filter_in_list_roundtrips() {
    let filter = Filter::In {
        field: FieldTarget::Source(path1()),
        values: vec![
            FilterValue::Int(1),
            FilterValue::Int(2),
            FilterValue::Int(3),
        ],
    };
    assert_eq!(numeric_roundtrip(&filter), filter);
}

#[test]
fn test_filter_not_combinator_roundtrips() {
    let filter = Filter::Not {
        filter: Box::new(Filter::IsNull {
            field: FieldTarget::Source(path1()),
        }),
    };
    assert_eq!(numeric_roundtrip(&filter), filter);
}

#[test]
fn test_filter_and_or_roundtrip() {
    let filter = Filter::And {
        filters: vec![
            Filter::Eq {
                field: FieldTarget::Source(path1()),
                value: FilterValue::Bool(true),
            },
            Filter::Or {
                filters: vec![
                    Filter::Gt {
                        field: FieldTarget::Source(path1()),
                        value: FilterValue::Int(18),
                    },
                    Filter::Lt {
                        field: FieldTarget::Source(path1()),
                        value: FilterValue::Int(65),
                    },
                ],
            },
        ],
    };
    assert_eq!(numeric_roundtrip(&filter), filter);
}

#[test]
fn test_filter_field_eq_value_compare_roundtrip() {
    let filter = Filter::ValueCompare {
        left: FilterValue::FieldRef {
            path: shamir_query_types::read::FieldTarget::Source(path1()),
        },
        cmp: shamir_query_types::filter::ValueCompareOp::Eq,
        right: FilterValue::FieldRef {
            path: shamir_query_types::read::FieldTarget::Output(
                shamir_query_types::read::OutputSlot(0),
            ),
        },
    };
    assert_eq!(numeric_roundtrip(&filter), filter);
}

#[test]
fn test_filter_multi_segment_path_roundtrips_distinctly() {
    // [1, 2] and [2, 1] must not alias; single-segment [3] stays one segment
    // (a literal-key argument is never split).
    let a = Filter::IsNull {
        field: FieldTarget::Source(
            shamir_query_types::read::IdPath::new(vec![
                shamir_query_types::read::FieldId::new(1).unwrap(),
                shamir_query_types::read::FieldId::new(2).unwrap(),
            ])
            .unwrap(),
        ),
    };
    let b = Filter::IsNull {
        field: FieldTarget::Source(
            shamir_query_types::read::IdPath::new(vec![
                shamir_query_types::read::FieldId::new(2).unwrap(),
                shamir_query_types::read::FieldId::new(1).unwrap(),
            ])
            .unwrap(),
        ),
    };
    let c = Filter::IsNull {
        field: FieldTarget::Source(
            shamir_query_types::read::IdPath::new(vec![
                shamir_query_types::read::FieldId::new(3).unwrap()
            ])
            .unwrap(),
        ),
    };
    assert_ne!(numeric_roundtrip(&a), numeric_roundtrip(&b));
    assert_ne!(numeric_roundtrip(&a), numeric_roundtrip(&c));
    let back = numeric_roundtrip(&c);
    assert_eq!(back, c);
    match back {
        Filter::IsNull { ref field } if matches!(field, FieldTarget::Source(path) if path.segments().len() == 1) =>
            {}
        _ => panic!("expected single-segment IsNull"),
    }
}

// ============================================================================
// Restored operator coverage (numeric successors of the named-grammar tests)
// ============================================================================

#[test]
fn test_filter_eq_boolean() {
    let filter = Filter::Eq {
        field: FieldTarget::Source(p(1)),
        value: FilterValue::Bool(true),
    };
    assert_eq!(numeric_roundtrip(&filter), filter);
}

#[test]
fn test_filter_eq_null() {
    let filter = Filter::Eq {
        field: FieldTarget::Source(p(2)),
        value: FilterValue::Null,
    };
    assert_eq!(numeric_roundtrip(&filter), filter);
}

#[test]
fn test_filter_gte() {
    let filter = Filter::Gte {
        field: FieldTarget::Source(p(3)),
        value: FilterValue::Int(50000),
    };
    assert_eq!(numeric_roundtrip(&filter), filter);
}

#[test]
fn test_filter_lte() {
    let filter = Filter::Lte {
        field: FieldTarget::Source(p(4)),
        value: FilterValue::Int(100),
    };
    assert_eq!(numeric_roundtrip(&filter), filter);
}

#[test]
fn test_filter_is_not_null() {
    let filter = Filter::IsNotNull {
        field: FieldTarget::Source(p(5)),
    };
    assert_eq!(numeric_roundtrip(&filter), filter);
}

#[test]
fn test_nested_logical_three_levels() {
    let filter = Filter::And {
        filters: vec![
            Filter::Or {
                filters: vec![
                    Filter::Eq {
                        field: FieldTarget::Source(p(1)),
                        value: FilterValue::String("active".to_string()),
                    },
                    Filter::Eq {
                        field: FieldTarget::Source(p(1)),
                        value: FilterValue::String("pending".to_string()),
                    },
                ],
            },
            Filter::Gt {
                field: FieldTarget::Source(p(2)),
                value: FilterValue::Int(18),
            },
            Filter::And {
                filters: vec![
                    Filter::Eq {
                        field: FieldTarget::Source(p(3)),
                        value: FilterValue::String("engineering".to_string()),
                    },
                    Filter::Gte {
                        field: FieldTarget::Source(p(4)),
                        value: FilterValue::Int(50000),
                    },
                ],
            },
        ],
    };
    let back = numeric_roundtrip(&filter);
    assert!(matches!(back, Filter::And { ref filters } if filters.len() == 3));
    assert_eq!(back, filter);
}

#[test]
fn test_not_with_or() {
    let filter = Filter::Not {
        filter: Box::new(Filter::Or {
            filters: vec![
                Filter::Eq {
                    field: FieldTarget::Source(p(1)),
                    value: FilterValue::String("banned".to_string()),
                },
                Filter::Eq {
                    field: FieldTarget::Source(p(1)),
                    value: FilterValue::String("deleted".to_string()),
                },
            ],
        }),
    };
    let back = numeric_roundtrip(&filter);
    assert!(matches!(
        back,
        Filter::Not { ref filter } if matches!(**filter, Filter::Or { .. })
    ));
    assert_eq!(back, filter);
}

#[test]
fn test_complex_permission_check() {
    let filter = Filter::And {
        filters: vec![
            Filter::Or {
                filters: vec![
                    Filter::And {
                        filters: vec![
                            Filter::Eq {
                                field: FieldTarget::Source(p(1)),
                                value: FilterValue::String("admin".to_string()),
                            },
                            Filter::Eq {
                                field: FieldTarget::Source(p(2)),
                                value: FilterValue::Bool(true),
                            },
                        ],
                    },
                    Filter::Eq {
                        field: FieldTarget::Source(p(3)),
                        value: FilterValue::Bool(true),
                    },
                ],
            },
            Filter::Gt {
                field: FieldTarget::Source(p(4)),
                value: FilterValue::Int(5),
            },
        ],
    };
    let back = numeric_roundtrip(&filter);
    assert!(matches!(back, Filter::And { ref filters } if filters.len() == 2));
    assert_eq!(back, filter);
}

// ============================================================================
// Field references in comparison values ($ref)
// ============================================================================

#[test]
fn test_filter_value_field_ref() {
    let v = FilterValue::FieldRef {
        path: FieldTarget::Source(p(1)),
    };
    let back = numeric_value_roundtrip(&v);
    assert!(matches!(back, FilterValue::FieldRef { ref path }
            if *path == FieldTarget::Source(p(1))));
    assert_eq!(back, v);
}

#[test]
fn test_filter_value_field_ref_nested() {
    let v = FilterValue::FieldRef {
        path: FieldTarget::Source(
            IdPath::new(vec![FieldId::new(1).unwrap(), FieldId::new(2).unwrap()]).unwrap(),
        ),
    };
    let back = numeric_value_roundtrip(&v);
    assert!(matches!(back, FilterValue::FieldRef { .. }));
    assert_eq!(back, v);
}

#[test]
fn test_filter_eq_with_field_ref() {
    let filter = Filter::Eq {
        field: FieldTarget::Source(p(1)),
        value: FilterValue::FieldRef {
            path: FieldTarget::Source(p(2)),
        },
    };
    assert_eq!(numeric_roundtrip(&filter), filter);
}

#[test]
fn test_filter_gt_with_field_ref() {
    let filter = Filter::Gt {
        field: FieldTarget::Source(p(1)),
        value: FilterValue::FieldRef {
            path: FieldTarget::Source(p(2)),
        },
    };
    assert_eq!(numeric_roundtrip(&filter), filter);
}

#[test]
fn test_filter_with_mixed_values() {
    let filter = Filter::And {
        filters: vec![
            Filter::Eq {
                field: FieldTarget::Source(p(1)),
                value: FilterValue::String("active".to_string()),
            },
            Filter::Gte {
                field: FieldTarget::Source(p(2)),
                value: FilterValue::FieldRef {
                    path: FieldTarget::Source(p(3)),
                },
            },
        ],
    };
    assert!(
        matches!(numeric_roundtrip(&filter), Filter::And { ref filters } if filters.len() == 2)
    );
}

#[test]
fn test_filter_value_array_with_field_refs() {
    let v = FilterValue::Array(vec![
        FilterValue::FieldRef {
            path: FieldTarget::Source(p(1)),
        },
        FilterValue::Int(42),
        FilterValue::String("literal".to_string()),
    ]);
    let back = numeric_value_roundtrip(&v);
    match back {
        FilterValue::Array(ref arr) => {
            assert_eq!(arr.len(), 3);
            assert!(matches!(&arr[0], FilterValue::FieldRef { .. }));
            assert!(matches!(&arr[1], FilterValue::Int(42)));
            assert!(matches!(&arr[2], FilterValue::String(ref s) if s == "literal"));
        }
        _ => panic!("Expected Array"),
    }
    assert_eq!(back, v);
}

#[test]
fn test_field_ref_helper() {
    let v = FilterValue::field_ref(FieldTarget::Source(p(1)));
    assert!(matches!(v, FilterValue::FieldRef { ref path }
        if *path == FieldTarget::Source(p(1))));
}

// ============================================================================
// FilterValue literal types
// ============================================================================

#[test]
fn test_filter_value_types() {
    let cases = vec![
        FilterValue::String("hello".to_string()),
        FilterValue::Int(42),
        FilterValue::Float(19.99),
        FilterValue::Bool(true),
        FilterValue::Null,
        FilterValue::Array(vec![
            FilterValue::Int(1),
            FilterValue::Int(2),
            FilterValue::Int(3),
        ]),
    ];
    for v in &cases {
        assert_eq!(&numeric_value_roundtrip(v), v);
    }
}

// ============================================================================
// System function calls ($fn)
// ============================================================================

#[test]
fn test_fn_call_simple() {
    let v = FilterValue::FnCall {
        call: FnCall::simple("NOW"),
    };
    match numeric_value_roundtrip(&v) {
        FilterValue::FnCall { call } => {
            assert_eq!(call.name(), "NOW");
            assert!(call.args().is_empty());
        }
        other => panic!("Expected FnCall, got {other:?}"),
    }
}

#[test]
fn test_fn_call_complex_with_args() {
    let v = FilterValue::FnCall {
        call: FnCall::complex(
            "COALESCE",
            vec![
                FilterValue::Null,
                FilterValue::String("default".to_string()),
            ],
        ),
    };
    match numeric_value_roundtrip(&v) {
        FilterValue::FnCall { call } => {
            assert_eq!(call.name(), "COALESCE");
            assert_eq!(call.args().len(), 2);
        }
        other => panic!("Expected FnCall, got {other:?}"),
    }
}

#[test]
fn test_fn_call_in_filter() {
    let filter = Filter::Gte {
        field: FieldTarget::Source(p(1)),
        value: FilterValue::FnCall {
            call: FnCall::simple("NOW"),
        },
    };
    match numeric_roundtrip(&filter) {
        Filter::Gte { field, value } => {
            assert_eq!(field, FieldTarget::Source(p(1)));
            assert!(matches!(value, FilterValue::FnCall { .. }));
        }
        other => panic!("Expected Gte filter, got {other:?}"),
    }
}

// ============================================================================
// Expressions ($expr)
// ============================================================================

#[test]
fn test_expr_add() {
    let v = FilterValue::Expr {
        expr: FilterExpr::new(
            FilterExprOp::Add,
            vec![FilterValue::Int(10), FilterValue::Int(20)],
        ),
    };
    match numeric_value_roundtrip(&v) {
        FilterValue::Expr { expr } => {
            assert!(matches!(expr.op, FilterExprOp::Add));
            assert_eq!(expr.args.len(), 2);
        }
        other => panic!("Expected Expr, got {other:?}"),
    }
}

#[test]
fn test_expr_mul_with_field_ref() {
    let v = FilterValue::Expr {
        expr: FilterExpr::new(
            FilterExprOp::Mul,
            vec![
                FilterValue::FieldRef {
                    path: FieldTarget::Source(p(1)),
                },
                FilterValue::Float(1.1),
            ],
        ),
    };
    match numeric_value_roundtrip(&v) {
        FilterValue::Expr { expr } => {
            assert!(matches!(expr.op, FilterExprOp::Mul));
            assert_eq!(expr.args.len(), 2);
        }
        other => panic!("Expected Expr, got {other:?}"),
    }
}

#[test]
fn test_expr_concat() {
    let v = FilterValue::Expr {
        expr: FilterExpr::new(
            FilterExprOp::Concat,
            vec![
                FilterValue::FieldRef {
                    path: FieldTarget::Source(p(1)),
                },
                FilterValue::String(" ".to_string()),
                FilterValue::FieldRef {
                    path: FieldTarget::Source(p(2)),
                },
            ],
        ),
    };
    match numeric_value_roundtrip(&v) {
        FilterValue::Expr { expr } => {
            assert!(matches!(expr.op, FilterExprOp::Concat));
            assert_eq!(expr.args.len(), 3);
        }
        other => panic!("Expected Expr, got {other:?}"),
    }
}

#[test]
fn test_expr_in_filter() {
    let filter = Filter::Gt {
        field: FieldTarget::Source(p(1)),
        value: FilterValue::Expr {
            expr: FilterExpr::new(
                FilterExprOp::Mul,
                vec![
                    FilterValue::FieldRef {
                        path: FieldTarget::Source(p(2)),
                    },
                    FilterValue::FieldRef {
                        path: FieldTarget::Source(p(3)),
                    },
                ],
            ),
        },
    };
    match numeric_roundtrip(&filter) {
        Filter::Gt { field, value } => {
            assert_eq!(field, FieldTarget::Source(p(1)));
            assert!(matches!(value, FilterValue::Expr { .. }));
        }
        other => panic!("Expected Gt filter, got {other:?}"),
    }
}

// ============================================================================
// Conditionals ($cond)
// ============================================================================

#[test]
fn test_cond_simple() {
    let v = FilterValue::Cond {
        cond: Box::new(Cond::new(
            Filter::Eq {
                field: FieldTarget::Source(p(1)),
                value: FilterValue::Bool(true),
            },
            FilterValue::String("yes".to_string()),
            FilterValue::String("no".to_string()),
        )),
    };
    match numeric_value_roundtrip(&v) {
        FilterValue::Cond { cond } => {
            assert!(matches!(*cond.condition, Filter::Eq { .. }));
            assert!(matches!(cond.then, FilterValue::String(ref s) if s == "yes"));
            assert!(matches!(cond.or_else, FilterValue::String(ref s) if s == "no"));
        }
        other => panic!("Expected Cond, got {other:?}"),
    }
}

#[test]
fn test_cond_with_expr_in_branches() {
    let v = FilterValue::Cond {
        cond: Box::new(Cond::new(
            Filter::Gte {
                field: FieldTarget::Source(p(1)),
                value: FilterValue::Int(100),
            },
            FilterValue::Expr {
                expr: FilterExpr::new(
                    FilterExprOp::Mul,
                    vec![
                        FilterValue::FieldRef {
                            path: FieldTarget::Source(p(1)),
                        },
                        FilterValue::Int(2),
                    ],
                ),
            },
            FilterValue::FieldRef {
                path: FieldTarget::Source(p(1)),
            },
        )),
    };
    match numeric_value_roundtrip(&v) {
        FilterValue::Cond { cond } => {
            assert!(matches!(*cond.condition, Filter::Gte { .. }));
            assert!(matches!(cond.then, FilterValue::Expr { .. }));
            assert!(matches!(cond.or_else, FilterValue::FieldRef { .. }));
        }
        other => panic!("Expected Cond, got {other:?}"),
    }
}

#[test]
fn test_cond_nested() {
    let v = FilterValue::Cond {
        cond: Box::new(Cond::new(
            Filter::Gte {
                field: FieldTarget::Source(p(1)),
                value: FilterValue::Int(100),
            },
            FilterValue::String("vip".to_string()),
            FilterValue::Cond {
                cond: Box::new(Cond::new(
                    Filter::Gte {
                        field: FieldTarget::Source(p(1)),
                        value: FilterValue::Int(50),
                    },
                    FilterValue::String("regular".to_string()),
                    FilterValue::String("newbie".to_string()),
                )),
            },
        )),
    };
    match numeric_value_roundtrip(&v) {
        FilterValue::Cond { cond } => {
            assert!(matches!(*cond.condition, Filter::Gte { .. }));
            assert!(matches!(cond.then, FilterValue::String(ref s) if s == "vip"));
            assert!(matches!(cond.or_else, FilterValue::Cond { .. }));
        }
        other => panic!("Expected Cond, got {other:?}"),
    }
}

#[test]
fn test_cond_in_filter() {
    let filter = Filter::Eq {
        field: FieldTarget::Source(p(1)),
        value: FilterValue::Cond {
            cond: Box::new(Cond::new(
                Filter::Gte {
                    field: FieldTarget::Source(p(2)),
                    value: FilterValue::Int(100),
                },
                FilterValue::String("vip".to_string()),
                FilterValue::String("regular".to_string()),
            )),
        },
    };
    match numeric_roundtrip(&filter) {
        Filter::Eq { field, value } => {
            assert_eq!(field, FieldTarget::Source(p(1)));
            assert!(matches!(value, FilterValue::Cond { .. }));
        }
        other => panic!("Expected Eq filter, got {other:?}"),
    }
}

// ============================================================================
// Retired named grammar refusal
// ============================================================================

/// The old named wire shape (`{"op":"eq","field":…}` marker maps) must not
/// decode as a numeric `Filter`: numeric maps have unsigned keys and named
/// members are tombstoned.
#[test]
fn test_named_wire_grammar_is_refused() {
    let named = mpack!({
        "op": "eq",
        "field": "status",
        "value": "active"
    });
    let bytes = rmp_serde::to_vec_named(&named).expect("encode legacy named map");
    let decoded: Result<Filter, _> = wire_decode(&bytes);
    assert!(
        decoded.is_err(),
        "the retired named grammar must not decode as a numeric Filter"
    );
    // Even through the plain serde decode, a bare named Filter map is not an
    // admitted shape: the Deserialize is numeric-only.
    let direct: Result<Filter, _> = rmp_serde::from_slice(&bytes);
    assert!(direct.is_err());
}

/// A numeric `Filter` decodes only through the one numeric serde decoder —
/// there is no separate named decode path.
#[test]
fn test_numeric_filter_is_not_named_decodable() {
    let filter = Filter::Eq {
        field: FieldTarget::Source(path1()),
        value: FilterValue::String("active".to_string()),
    };
    let bytes = wire_encode(&filter).expect("numeric encode");
    let direct: Filter =
        rmp_serde::from_slice(&bytes).expect("numeric bytes decode through the numeric path");
    assert_eq!(direct, filter);
    assert_eq!(wire_decode::<Filter>(&bytes).expect("wire decode"), filter);
}

/// A vector predicate has no row node, so no negation can turn it into a
/// match, and row contexts refuse it by name.
#[test]
fn vector_similarity_never_matches_a_row() {
    let vector = Filter::VectorSimilarity {
        field: FieldTarget::Source(path1()),
        query: vec![1.0],
        k: 1,
        ef_search: None,
        oversample: None,
    };
    let interner = Interner::new();
    let negated = Filter::Not {
        filter: Box::new(vector.clone()),
    };
    for filter in [&vector, &negated] {
        assert!(try_compile_filter(filter, &interner).is_err());
        assert!(matches!(
            compile_filter(filter, &interner),
            FilterNode::False
        ));
        assert!(check_row_filter(filter).is_err());
        assert!(check_having_filter(filter).is_err());
    }
}

fn rowless_cond(condition: Filter) -> FilterValue {
    FilterValue::Cond {
        cond: Box::new(Cond::new(
            condition,
            FilterValue::Int(1),
            FilterValue::Int(0),
        )),
    }
}

fn rowless_ref() -> FilterValue {
    FilterValue::FieldRef {
        path: FieldTarget::Source(IdPath::new(vec![FieldId::new(1).unwrap()]).unwrap()),
    }
}

fn values_equal(left: FilterValue) -> Filter {
    Filter::ValueCompare {
        left,
        cmp: shamir_query_types::filter::ValueCompareOp::Eq,
        right: FilterValue::Int(1),
    }
}

#[test]
fn a_value_without_a_row_refuses_what_reads_one() {
    let field = FieldTarget::Source(IdPath::new(vec![FieldId::new(1).unwrap()]).unwrap());
    let test = Filter::IsNull { field };
    for refused in [
        rowless_cond(test.clone()),
        rowless_cond(Filter::Not {
            filter: Box::new(test.clone()),
        }),
        rowless_cond(values_equal(rowless_cond(test.clone()))),
        rowless_cond(values_equal(rowless_ref())),
        FilterValue::Array(vec![rowless_cond(test)]),
        FilterValue::Navigation { steps: Vec::new() },
    ] {
        assert!(check_rowless_value(&refused, true).is_err(), "{refused:?}");
    }
    assert!(check_rowless_value(&rowless_ref(), false).is_err());
}

#[test]
fn a_value_without_a_row_keeps_what_needs_none() {
    for kept in [
        FilterValue::Int(1),
        FilterValue::Param {
            slot: shamir_query_types::read::BindingSlot(0),
        },
        rowless_cond(values_equal(FilterValue::Int(1))),
        // Resolved against the written document.
        rowless_ref(),
    ] {
        assert!(check_rowless_value(&kept, true).is_ok(), "{kept:?}");
    }
}
