//! Tests for `val::expr` / `val::add` / `val::sub` / … — every constructor is
//! verified against exact wire shape and round-tripped through msgpack.

use shamir_query_types::filter::{FilterExpr, FilterExprOp, FilterValue};
use shamir_query_types::read::FieldId;

use crate::dict::{DictError, FieldResolver};
use crate::val::*;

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

impl FieldResolver for TestDict {
    fn field(&self, name: &str) -> Result<FieldId, DictError> {
        Ok(fid(name))
    }
}

fn scope() -> std::rc::Rc<dyn FieldResolver> {
    std::rc::Rc::new(TestDict)
}

/// Local shim shadowing the glob import: resolve through the test dictionary.
fn col(path_: impl IntoFieldPath) -> FilterValue {
    crate::val::col(scope().as_ref(), path_).expect("field resolved")
}

/// `col` values carry a `FieldTarget` (ID-based, FK1), which refuses the
/// named msgpack encoding, so assert exact structure plus a canonical wire
/// encode/decode round trip instead of a named literal block.
fn assert_wire(fv: FilterValue, expected: FilterValue) {
    let bytes = shamir_query_types::wire::codec::wire_encode(&fv).expect("wire encode");
    let back: FilterValue =
        shamir_query_types::wire::codec::wire_decode(&bytes).expect("wire decode");
    assert_eq!(back, expected, "wire shape mismatch");
    let again = shamir_query_types::wire::codec::wire_encode(&back).expect("re-encode");
    assert_eq!(again, bytes, "round-trip mismatch");
}

// ── generic expr(op, args) ───────────────────────────────────────────

#[test]
fn expr_generic_add() {
    // Structural: built via val::expr must equal hand-built DTO.
    let built = expr(FilterExprOp::Add, [col("a"), lit(1_i64)]);
    let hand = FilterValue::Expr {
        expr: FilterExpr::new(FilterExprOp::Add, vec![col("a"), lit(1_i64)]),
    };
    assert_eq!(built, hand);

    // Wire shape.
    assert_wire(
        built,
        FilterValue::Expr {
            expr: FilterExpr::new(FilterExprOp::Add, vec![col("a"), lit(1_i64)]),
        },
    );
}

// ── arithmetic wrappers ──────────────────────────────────────────────

#[test]
fn add_arithmetic() {
    assert_wire(
        add(col("price"), lit(10_i64)),
        FilterValue::Expr {
            expr: FilterExpr::new(FilterExprOp::Add, vec![col("price"), lit(10_i64)]),
        },
    );
}

#[test]
fn sub_arithmetic() {
    assert_wire(
        sub(col("total"), col("discount")),
        FilterValue::Expr {
            expr: FilterExpr::new(FilterExprOp::Sub, vec![col("total"), col("discount")]),
        },
    );
}

#[test]
fn mul_arithmetic() {
    assert_wire(
        mul(col("qty"), lit(1.5_f64)),
        FilterValue::Expr {
            expr: FilterExpr::new(FilterExprOp::Mul, vec![col("qty"), lit(1.5_f64)]),
        },
    );
}

#[test]
fn div_arithmetic() {
    assert_wire(
        div(col("sum"), lit(2_i64)),
        FilterValue::Expr {
            expr: FilterExpr::new(FilterExprOp::Div, vec![col("sum"), lit(2_i64)]),
        },
    );
}

#[test]
fn modulo_arithmetic() {
    assert_wire(
        modulo(col("n"), lit(3_i64)),
        FilterValue::Expr {
            expr: FilterExpr::new(FilterExprOp::Mod, vec![col("n"), lit(3_i64)]),
        },
    );
}

#[test]
fn neg_unary() {
    assert_wire(
        neg(col("balance")),
        FilterValue::Expr {
            expr: FilterExpr::new(FilterExprOp::Neg, vec![col("balance")]),
        },
    );
}

// ── string wrappers ──────────────────────────────────────────────────

#[test]
fn concat_strings() {
    assert_wire(
        concat([col("first"), lit(" "), col("last")]),
        FilterValue::Expr {
            expr: FilterExpr::new(
                FilterExprOp::Concat,
                vec![col("first"), lit(" "), col("last")],
            ),
        },
    );
}

#[test]
fn lower_string() {
    assert_wire(
        lower(col("email")),
        FilterValue::Expr {
            expr: FilterExpr::new(FilterExprOp::Lower, vec![col("email")]),
        },
    );
}

#[test]
fn upper_string() {
    assert_wire(
        upper(col("name")),
        FilterValue::Expr {
            expr: FilterExpr::new(FilterExprOp::Upper, vec![col("name")]),
        },
    );
}

#[test]
fn trim_string() {
    assert_wire(
        trim(col("raw")),
        FilterValue::Expr {
            expr: FilterExpr::new(FilterExprOp::Trim, vec![col("raw")]),
        },
    );
}

#[test]
fn length_string() {
    assert_wire(
        length(col("name")),
        FilterValue::Expr {
            expr: FilterExpr::new(FilterExprOp::Length, vec![col("name")]),
        },
    );
}

// ── logic wrappers ───────────────────────────────────────────────────

#[test]
fn and_expr_logic() {
    assert_wire(
        and_expr([col("active"), col("verified")]),
        FilterValue::Expr {
            expr: FilterExpr::new(FilterExprOp::And, vec![col("active"), col("verified")]),
        },
    );
}

#[test]
fn or_expr_logic() {
    assert_wire(
        or_expr([col("a"), col("b")]),
        FilterValue::Expr {
            expr: FilterExpr::new(FilterExprOp::Or, vec![col("a"), col("b")]),
        },
    );
}

#[test]
fn not_expr_logic() {
    assert_wire(
        not_expr(col("deleted")),
        FilterValue::Expr {
            expr: FilterExpr::new(FilterExprOp::Not, vec![col("deleted")]),
        },
    );
}

// ── nesting ──────────────────────────────────────────────────────────

#[test]
fn nested_expr() {
    // (price * qty) - discount
    let inner = mul(col("price"), col("qty"));
    let outer = sub(inner, col("discount"));
    assert_wire(
        outer,
        FilterValue::Expr {
            expr: FilterExpr::new(
                FilterExprOp::Sub,
                vec![
                    FilterValue::Expr {
                        expr: FilterExpr::new(FilterExprOp::Mul, vec![col("price"), col("qty")]),
                    },
                    col("discount"),
                ],
            ),
        },
    );
}
