//! Tests for `select` module — every constructor is verified against the
//! exact wire DTO and round-tripped through the canonical numeric msgpack
//! codec (FK1: paths travel as `FieldTarget`/`IdPath` and output columns as
//! `OutputSlot`s, so the named-text `mpack!` literal shape is replaced by
//! hand-built expected `SelectItem`s compared after a wire encode/decode
//! round trip — same assertion strength, ID-based grammar).

use shamir_query_types::read::{
    AggFunc, AggregateField, FieldId, FieldTarget, IdPath, OutputSlot, SelectExpr, SelectExprValue,
    SelectItem,
};

use crate::dict::{DictError, FieldResolver};
use crate::select::*;
use crate::val::IntoFieldPath;
use crate::val::{col as _col, func as vfunc, lit};

// ── dictionary scope ─────────────────────────────────────────────────

/// Deterministic test dictionary: every spelling maps to a stable nonzero
/// `FieldId` (FNV-1a), mirroring a repo-published dump without network I/O.
#[derive(Debug, Clone, Copy, Default)]
struct TestDict;

fn fid(name: &str) -> FieldId {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in name.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    FieldId::new(hash).expect("FNV-1a hash must be nonzero")
}

fn id_path(segments: &[&str]) -> IdPath {
    IdPath::new(segments.iter().map(|s| fid(s)).collect()).expect("nonempty path")
}

fn src(segments: &[&str]) -> FieldTarget {
    FieldTarget::Source(id_path(segments))
}

impl FieldResolver for TestDict {
    fn field(&self, name: &str) -> Result<FieldId, DictError> {
        Ok(fid(name))
    }
}

fn scope() -> std::rc::Rc<dyn FieldResolver> {
    std::rc::Rc::new(TestDict)
}

/// Scoped shims shadowing the glob import (slot 0 = the constructor's
/// placeholder slot, re-assigned to the declaration ordinal by the builder).
fn field(path_: impl IntoFieldPath) -> SelectItem {
    crate::select::field(scope().as_ref(), path_).expect("field resolved")
}

fn field_as(path_: impl IntoFieldPath, slot: u64) -> SelectItem {
    crate::select::field_as(scope().as_ref(), path_, slot).expect("field resolved")
}

fn agg(func: AggFunc, field: impl IntoFieldPath, slot: u64) -> SelectItem {
    crate::select::agg(scope().as_ref(), func, field, slot).expect("field resolved")
}

fn agg_distinct(func: AggFunc, field: impl IntoFieldPath, slot: u64) -> SelectItem {
    crate::select::agg_distinct(scope().as_ref(), func, field, slot).expect("field resolved")
}

fn sum(field: impl IntoFieldPath, slot: u64) -> SelectItem {
    crate::select::sum(scope().as_ref(), field, slot).expect("field resolved")
}

fn avg(field: impl IntoFieldPath, slot: u64) -> SelectItem {
    crate::select::avg(scope().as_ref(), field, slot).expect("field resolved")
}

fn min(field: impl IntoFieldPath, slot: u64) -> SelectItem {
    crate::select::min(scope().as_ref(), field, slot).expect("field resolved")
}

fn max(field: impl IntoFieldPath, slot: u64) -> SelectItem {
    crate::select::max(scope().as_ref(), field, slot).expect("field resolved")
}

fn count(field: impl IntoFieldPath, slot: u64) -> SelectItem {
    crate::select::count(scope().as_ref(), field, slot).expect("field resolved")
}

fn agg_fn(name: &str, field: impl IntoFieldPath, slot: u64) -> SelectItem {
    crate::select::agg_fn(scope().as_ref(), name, field, slot).expect("field resolved")
}

fn agg_fn_distinct(name: &str, field: impl IntoFieldPath, slot: u64) -> SelectItem {
    crate::select::agg_fn_distinct(scope().as_ref(), name, field, slot).expect("field resolved")
}

fn agg_fn_with_args(
    name: &str,
    field: impl IntoFieldPath,
    slot: u64,
    args: impl IntoIterator<Item = shamir_query_types::filter::FilterValue>,
) -> SelectItem {
    crate::select::agg_fn_with_args(scope().as_ref(), name, field, slot, args)
        .expect("field resolved")
}

fn col(name: &str) -> shamir_query_types::filter::FilterValue {
    _col(scope().as_ref(), name).expect("field resolved")
}

// ── helpers ──────────────────────────────────────────────────────────

/// Encode through the canonical numeric wire codec, decode back, and assert
/// exact structural equality against the hand-built expected DTO, then
/// re-encode and assert byte-for-byte stability.
fn assert_wire(item: SelectItem, expected: SelectItem) {
    let bytes = shamir_query_types::wire::codec::wire_encode(&item).expect("wire encode");
    let got: SelectItem =
        shamir_query_types::wire::codec::wire_decode(&bytes).expect("wire decode");
    assert_eq!(got, expected, "wire shape mismatch");
    let again = shamir_query_types::wire::codec::wire_encode(&got).expect("re-encode");
    assert_eq!(again, bytes, "round-trip mismatch");
}

// ── all ──────────────────────────────────────────────────────────────

#[test]
fn test_all() {
    assert_wire(all(), SelectItem::All);
}

// ── field ────────────────────────────────────────────────────────────

#[test]
fn test_field_single_segment() {
    assert_wire(
        field("name"),
        SelectItem::Field {
            path: src(&["name"]),
            alias: OutputSlot(0),
        },
    );
}

#[test]
fn test_field_nested_path() {
    assert_wire(
        field(["address", "zip"]),
        SelectItem::Field {
            path: src(&["address", "zip"]),
            alias: OutputSlot(0),
        },
    );
}

#[test]
fn test_field_as() {
    // Pre-FK1 the alias was a display name; the wire carries the output
    // slot (FK1 row 6) and the label stays presentation-only.
    assert_wire(
        field_as("email", 3),
        SelectItem::Field {
            path: src(&["email"]),
            alias: OutputSlot(3),
        },
    );
}

// ── func (scalar function in projection) ────────────────────────────

#[test]
fn test_func() {
    assert_wire(
        func("strings/upper", [col("name")], 2),
        SelectItem::Function {
            name: "strings/upper".to_owned(),
            args: vec![col_as_ref("name")],
            alias: OutputSlot(2),
        },
    );
}

#[test]
fn test_func_nested_args() {
    assert_wire(
        func(
            "strings/concat",
            [vfunc("strings/upper", [col("name")]), crate::val::lit("!")],
            5,
        ),
        SelectItem::Function {
            name: "strings/concat".to_owned(),
            args: vec![
                vfunc("strings/upper", [col_as_ref("name")]),
                crate::val::lit("!"),
            ],
            alias: OutputSlot(5),
        },
    );
}

fn col_as_ref(name: &str) -> shamir_query_types::filter::FilterValue {
    shamir_query_types::filter::FilterValue::FieldRef { path: src(&[name]) }
}

// ── expr / expr_as (computed SELECT expression, #1024) ──────────────

#[test]
fn test_expr_as_literal_only() {
    assert_wire(
        expr_as(
            SelectExpr::Add {
                left: Box::new(SelectExpr::Literal {
                    value: SelectExprValue::Int(2),
                }),
                right: Box::new(SelectExpr::Literal {
                    value: SelectExprValue::Int(3),
                }),
            },
            7,
        ),
        SelectItem::Expression {
            expr: SelectExpr::Add {
                left: Box::new(SelectExpr::Literal {
                    value: SelectExprValue::Int(2),
                }),
                right: Box::new(SelectExpr::Literal {
                    value: SelectExprValue::Int(3),
                }),
            },
            alias: OutputSlot(7),
        },
    );
}

#[test]
fn test_expr_as_field_arithmetic() {
    assert_wire(
        expr_as(
            SelectExpr::Mul {
                left: Box::new(SelectExpr::Field {
                    path: FieldTarget::Source(id_path(&["price"])),
                }),
                right: Box::new(SelectExpr::Field {
                    path: FieldTarget::Source(id_path(&["qty"])),
                }),
            },
            1,
        ),
        SelectItem::Expression {
            expr: SelectExpr::Mul {
                left: Box::new(SelectExpr::Field {
                    path: FieldTarget::Source(id_path(&["price"])),
                }),
                right: Box::new(SelectExpr::Field {
                    path: FieldTarget::Source(id_path(&["qty"])),
                }),
            },
            alias: OutputSlot(1),
        },
    );
}

#[test]
fn test_expr_no_alias_omits_alias_key() {
    assert_wire(
        expr(SelectExpr::Literal {
            value: SelectExprValue::Int(1),
        }),
        SelectItem::Expression {
            expr: SelectExpr::Literal {
                value: SelectExprValue::Int(1),
            },
            alias: OutputSlot(0),
        },
    );
}

// ── count_all ────────────────────────────────────────────────────────

#[test]
fn test_count_all() {
    assert_wire(
        count_all(4),
        SelectItem::CountAll {
            alias: OutputSlot(4),
        },
    );
}

// ── agg (built-in aggregates) ───────────────────────────────────────

#[test]
fn test_agg_sum() {
    assert_wire(
        agg(AggFunc::Sum, "amount", 1),
        SelectItem::Aggregate {
            func: AggFunc::Sum,
            field: AggregateField::Field(id_path(&["amount"])),
            input: None,
            alias: OutputSlot(1),
            distinct: false,
        },
    );
}

#[test]
fn test_agg_distinct() {
    assert_wire(
        agg_distinct(AggFunc::Count, "email", 2),
        SelectItem::Aggregate {
            func: AggFunc::Count,
            field: AggregateField::Field(id_path(&["email"])),
            input: None,
            alias: OutputSlot(2),
            distinct: true,
        },
    );
}

// ── convenience wrappers ────────────────────────────────────────────

fn sum_expected(field_path: &[&str], slot: u64) -> SelectItem {
    SelectItem::Aggregate {
        func: AggFunc::Sum,
        field: AggregateField::Field(id_path(field_path)),
        input: None,
        alias: OutputSlot(slot),
        distinct: false,
    }
}

#[test]
fn test_sum() {
    assert_wire(sum("amount", 1), sum_expected(&["amount"], 1));
}

#[test]
fn test_avg() {
    assert_wire(
        avg("score", 1),
        SelectItem::Aggregate {
            func: AggFunc::Avg,
            field: AggregateField::Field(id_path(&["score"])),
            input: None,
            alias: OutputSlot(1),
            distinct: false,
        },
    );
}

#[test]
fn test_min() {
    assert_wire(
        min("price", 1),
        SelectItem::Aggregate {
            func: AggFunc::Min,
            field: AggregateField::Field(id_path(&["price"])),
            input: None,
            alias: OutputSlot(1),
            distinct: false,
        },
    );
}

#[test]
fn test_max() {
    assert_wire(
        max("price", 1),
        SelectItem::Aggregate {
            func: AggFunc::Max,
            field: AggregateField::Field(id_path(&["price"])),
            input: None,
            alias: OutputSlot(1),
            distinct: false,
        },
    );
}

#[test]
fn test_count() {
    assert_wire(
        count("user_id", 1),
        SelectItem::Aggregate {
            func: AggFunc::Count,
            field: AggregateField::Field(id_path(&["user_id"])),
            input: None,
            alias: OutputSlot(1),
            distinct: false,
        },
    );
}

// ── agg_fn (funclib aggregates) ─────────────────────────────────────

fn agg_fn_expected(
    name: &str,
    field_path: &[&str],
    slot: u64,
    distinct: bool,
    args: Vec<shamir_query_types::filter::FilterValue>,
) -> SelectItem {
    SelectItem::AggregateFn {
        name: name.to_owned(),
        field: AggregateField::Field(id_path(field_path)),
        input: None,
        args,
        alias: OutputSlot(slot),
        distinct,
    }
}

#[test]
fn test_agg_fn() {
    assert_wire(
        agg_fn("median", "age", 3),
        agg_fn_expected("median", &["age"], 3, false, Vec::new()),
    );
}

#[test]
fn test_agg_fn_distinct() {
    assert_wire(
        agg_fn_distinct("count_distinct", "category", 2),
        agg_fn_expected("count_distinct", &["category"], 2, true, Vec::new()),
    );
}

// ── nested field paths in aggregates ────────────────────────────────

#[test]
fn test_agg_nested_path() {
    assert_wire(
        sum(["order", "amount"], 1),
        sum_expected(&["order", "amount"], 1),
    );
}

#[test]
fn test_agg_fn_nested_path() {
    assert_wire(
        agg_fn("stddev", ["stats", "latency"], 4),
        agg_fn_expected("stddev", &["stats", "latency"], 4, false, Vec::new()),
    );
}

#[test]
fn test_agg_fn_with_args() {
    assert_wire(
        agg_fn_with_args("percentile", "score", 5, [lit(0.9)]),
        agg_fn_expected("percentile", &["score"], 5, false, vec![lit(0.9_f64)]),
    );
}
