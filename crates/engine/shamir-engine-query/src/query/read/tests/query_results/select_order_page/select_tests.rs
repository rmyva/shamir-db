//! Tests for the read query execution pipeline (exec.rs) — numeric DTOs.

use shamir_funclib::scalar_resolver::ScalarResolver;
use shamir_query_types::filter::{FilterValue, FnCall};
use shamir_query_types::read::{FieldTarget, OutputSlot, SelectExpr, SelectExprValue, SelectItem};

use crate::query::read::exec::*;
use crate::query::read::*;
use shamir_types::core::interner::Interner;
use shamir_types::types::value::QueryValue;

use super::helpers::{field_path, make_records, order_field};

/// Numeric field select item: source path + output slot (item ordinal).
fn field_item(interner: &Interner, names: &[&str], slot: u64) -> SelectItem {
    SelectItem::Field {
        path: order_field(interner, names),
        alias: OutputSlot(slot),
    }
}

/// Numeric scalar-function select item (derived label = function name).
fn func_item(name: &str, args: Vec<FilterValue>, slot: u64) -> SelectItem {
    SelectItem::Function {
        name: name.to_string(),
        args,
        alias: OutputSlot(slot),
    }
}

/// `$ref` to a source path spelled through the test interner.
fn col_ref(interner: &Interner, names: &[&str]) -> FilterValue {
    FilterValue::FieldRef {
        path: order_field(interner, names),
    }
}

// ============================================================================
// apply_select_value tests
// ============================================================================

#[test]
fn select_all() {
    let interner = Interner::default();
    let records = make_records(&interner);
    let select = Select::all();

    let result = apply_select_value(
        &records,
        &select,
        &interner,
        ScalarResolver::builtins_only(),
    )
    .unwrap();
    assert_eq!(result.len(), 4);
    assert_eq!(result[0]["name"], "Alice");
    assert_eq!(result[0]["age"], 30_i64);
}

#[test]
fn select_specific_fields() {
    let interner = Interner::default();
    let records = make_records(&interner);
    let select = Select::fields([
        order_field(&interner, &["name"]),
        order_field(&interner, &["age"]),
    ]);

    let result = apply_select_value(
        &records,
        &select,
        &interner,
        ScalarResolver::builtins_only(),
    )
    .unwrap();
    assert_eq!(result.len(), 4);
    assert_eq!(result[0]["name"], "Alice");
    assert_eq!(result[0]["age"], 30_i64);
    // city should not be present
    match &result[0] {
        QueryValue::Map(m) => assert!(!m.contains_key("city")),
        _ => panic!("expected QueryValue::Map"),
    }
}

#[test]
fn select_field_output_key_is_derived_label() {
    // Numeric successor of `SELECT name AS user_name`: the alias member is
    // a numeric output slot; the server derives the display key from the
    // registered spelling of the referenced field. There is no public alias
    // string to honor, so the projected key IS the field's label and no
    // invented "user_name" key may appear.
    let interner = Interner::default();
    let records = make_records(&interner);
    let select = Select {
        items: vec![field_item(&interner, &["name"], 0)],
        distinct: false,
    };

    let result = apply_select_value(
        &records,
        &select,
        &interner,
        ScalarResolver::builtins_only(),
    )
    .unwrap();
    assert_eq!(result[0]["name"], "Alice");
    match &result[0] {
        QueryValue::Map(m) => {
            assert!(
                !m.contains_key("user_name"),
                "a numeric alias must not invent a public label"
            );
        }
        _ => panic!("expected QueryValue::Map"),
    }
}

#[test]
fn select_nonexistent_field_returns_null() {
    let interner = Interner::default();
    let records = make_records(&interner);
    let select = Select {
        items: vec![
            field_item(&interner, &["name"], 0),
            field_item(&interner, &["nonexistent"], 1),
        ],
        distinct: false,
    };

    let result = apply_select_value(
        &records,
        &select,
        &interner,
        ScalarResolver::builtins_only(),
    )
    .unwrap();
    assert_eq!(result[0]["name"], "Alice");
    assert!(result[0]["nonexistent"].is_null());
}

// ============================================================================
// scalar function projection (SelectItem::Function)
// ============================================================================

#[test]
fn select_scalar_function_projection() {
    let interner = Interner::default();
    let records = make_records(&interner);
    // SELECT name, strings/upper(name) — the function item's derived label
    // is the function name itself.
    let select = Select {
        items: vec![
            field_item(&interner, &["name"], 0),
            func_item("strings/upper", vec![col_ref(&interner, &["name"])], 1),
        ],
        distinct: false,
    };

    let result = apply_select_value(
        &records,
        &select,
        &interner,
        ScalarResolver::builtins_only(),
    )
    .unwrap();
    assert_eq!(result[0]["name"], "Alice");
    assert_eq!(result[0]["strings/upper"], "ALICE");
    assert_eq!(result[1]["strings/upper"], "BOB");
}

#[test]
fn select_scalar_function_nested_and_literal() {
    let interner = Interner::default();
    let records = make_records(&interner);
    // SELECT strings/concat(strings/upper(city), "!") -> "NYC!" etc.
    let select = Select {
        items: vec![func_item(
            "strings/concat",
            vec![
                FilterValue::FnCall {
                    call: FnCall::complex(
                        "strings/upper".to_string(),
                        vec![col_ref(&interner, &["city"])],
                    ),
                },
                FilterValue::String("!".to_string()),
            ],
            0,
        )],
        distinct: false,
    };

    let result = apply_select_value(
        &records,
        &select,
        &interner,
        ScalarResolver::builtins_only(),
    )
    .unwrap();
    assert_eq!(result[0]["strings/concat"], "NYC!");
}

#[test]
fn select_scalar_function_unknown_is_null() {
    let interner = Interner::default();
    let records = make_records(&interner);
    let select = Select {
        items: vec![func_item(
            "strings/nope",
            vec![col_ref(&interner, &["name"])],
            0,
        )],
        distinct: false,
    };

    let result = apply_select_value(
        &records,
        &select,
        &interner,
        ScalarResolver::builtins_only(),
    )
    .unwrap();
    match &result[0] {
        QueryValue::Map(m) => {
            assert_eq!(m.get("strings/nope"), Some(&QueryValue::Null))
        }
        _ => panic!("expected QueryValue::Map"),
    }
}

/// Computed expression keeps its `"expr"` default label.
#[test]
fn select_expression_default_label_is_expr() {
    let interner = Interner::default();
    let records = make_records(&interner);
    let select = Select {
        items: vec![SelectItem::Expression {
            expr: SelectExpr::Add {
                left: Box::new(SelectExpr::Field {
                    path: FieldTarget::Source(field_path(&interner, &["age"])),
                }),
                right: Box::new(SelectExpr::Literal {
                    value: SelectExprValue::Int(1),
                }),
            },
            alias: OutputSlot(0),
        }],
        distinct: false,
    };

    let result = apply_select_value(
        &records,
        &select,
        &interner,
        ScalarResolver::builtins_only(),
    )
    .unwrap();
    assert_eq!(result[0]["expr"], 31_i64);
}
