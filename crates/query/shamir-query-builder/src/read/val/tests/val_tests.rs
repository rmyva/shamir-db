//! Tests for `val` module — every constructor is verified against exact
//! wire shape and round-tripped through msgpack.

use std::rc::Rc;

use crate::dict::{DictError, FieldResolver};
use crate::val::*;
use shamir_query_types::filter::FilterValue;
use shamir_query_types::read::{FieldId, FieldTarget, IdPath, NavStep, OpSlot, RefStep};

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

fn path(segments: &[&str]) -> IdPath {
    IdPath::new(segments.iter().map(|s| fid(s)).collect()).expect("nonempty path")
}

impl FieldResolver for TestDict {
    fn field(&self, name: &str) -> Result<FieldId, DictError> {
        Ok(fid(name))
    }
}

fn scope() -> Rc<dyn FieldResolver> {
    Rc::new(TestDict)
}

/// Local shim shadowing the glob import: resolve through the test dictionary.
fn col(path_: impl IntoFieldPath) -> FilterValue {
    crate::val::col(scope().as_ref(), path_).expect("field resolved")
}

/// ID-based values cannot take the named msgpack path (FieldId/FieldTarget
/// refuse non-wire encodings), so assert exact structure plus a canonical
/// wire encode/decode round trip instead of a named `mpack!` literal.
fn assert_wire_struct(fv: FilterValue, expected: FilterValue) {
    let bytes = shamir_query_types::wire::codec::wire_encode(&fv).expect("wire encode");
    let back: FilterValue =
        shamir_query_types::wire::codec::wire_decode(&bytes).expect("wire decode");
    assert_eq!(back, expected, "wire shape mismatch");
    let again = shamir_query_types::wire::codec::wire_encode(&back).expect("re-encode");
    assert_eq!(again, bytes, "round-trip mismatch");
}

// ── helpers ──────────────────────────────────────────────────────────

/// FK1: FilterValue's `Serialize`/`Deserialize` are numeric-only, so the
/// named msgpack path (`to_vec_named`) emits the same bytes as the wire
/// codec; assert that identity, the expected wire shape, and both
/// round trips.
fn assert_wire(fv: FilterValue, expected: FilterValue) {
    let bytes = rmp_serde::to_vec_named(&fv).expect("serialize");
    let wire = shamir_query_types::wire::codec::wire_encode(&fv).expect("wire encode");
    assert_eq!(
        bytes, wire,
        "named-path msgpack equals the numeric wire bytes"
    );
    assert_eq!(
        wire,
        shamir_query_types::wire::codec::wire_encode(&expected).expect("expected encode"),
        "wire shape mismatch"
    );
    let back: FilterValue = rmp_serde::from_slice(&bytes).expect("round-trip");
    assert_eq!(back, fv, "round-trip mismatch");
    let decoded: FilterValue =
        shamir_query_types::wire::codec::wire_decode(&wire).expect("wire decode");
    assert_eq!(decoded, expected);
}

#[test]
fn rv_types_18ac0cfc_filter_entrypoint_parity() {
    // Builder-side parity of the `lit_u64` entrypoint with the canonical
    // numeric wire codec (FG-1). The old named-grammar decode matrix lives
    // in `shamir-query-types` (`filter_value_conv_tests`); the named Filter
    // grammar is refused on the wire since FK1, so parity is asserted
    // through `wire_encode`/`wire_decode` here.
    for value in [
        i64::MAX as u64,
        i64::MAX as u64 + 1,
        i64::MAX as u64 + 3,
        u64::MAX,
    ] {
        for is_array in [false, true] {
            let expected = if is_array {
                FilterValue::Array(vec![crate::val::lit_u64(value)])
            } else {
                crate::val::lit_u64(value)
            };
            let bytes =
                shamir_query_types::wire::codec::wire_encode(&expected).expect("wire encode");
            let back: FilterValue =
                shamir_query_types::wire::codec::wire_decode(&bytes).expect("wire decode");
            assert_eq!(back, expected, "value {value} array={is_array}");
            let again = shamir_query_types::wire::codec::wire_encode(&back).expect("re-encode");
            assert_eq!(again, bytes);
        }
    }
}

// ── lit / From impls ─────────────────────────────────────────────────

#[test]
fn lit_i64() {
    assert_wire(lit(42_i64), FilterValue::Int(42));
}

#[test]
fn lit_i32() {
    assert_wire(lit(42_i32), FilterValue::Int(42));
}

#[test]
fn lit_u32() {
    assert_wire(lit(100_u32), FilterValue::Int(100));
}

#[test]
fn lit_i16() {
    assert_wire(lit(7_i16), FilterValue::Int(7));
}

#[test]
fn lit_i8() {
    assert_wire(lit(3_i8), FilterValue::Int(3));
}

#[test]
fn lit_u8() {
    assert_wire(lit(255_u8), FilterValue::Int(255));
}

#[test]
fn lit_u16() {
    assert_wire(lit(1000_u16), FilterValue::Int(1000));
}

#[test]
fn test_lit_u64() {
    assert_wire(lit_u64(999), FilterValue::Int(999));
}

// ── FG-1: lit_u64 unified u64 contract (fix site 5) ─────────────────
//
// Values <= i64::MAX stay FilterValue::Int (unchanged). Values > i64::MAX
// become their exact decimal String — the same representation QueryValue::Big
// serialises to on the wire. No more silent wrapping (`v as i64`).

#[test]
fn fg1_lit_u64_i64_max_stays_int() {
    assert!(matches!(lit_u64(i64::MAX as u64), FilterValue::Int(i) if i == i64::MAX));
}

#[test]
fn fg1_lit_u64_i64_max_plus_one_becomes_string() {
    let overflow: u64 = i64::MAX as u64 + 1;
    match lit_u64(overflow) {
        FilterValue::String(s) => assert_eq!(s, "9223372036854775808"),
        other => panic!("expected String, got {other:?}"),
    }
}

#[test]
fn fg1_lit_u64_u64_max_becomes_exact_decimal_string() {
    // u64::MAX must be the exact decimal string — not the old wrapping result
    // Int(-1) and not a lossy number.
    match lit_u64(u64::MAX) {
        FilterValue::String(s) => {
            assert_eq!(s, "18446744073709551615");
            assert_ne!(s, "-1");
        }
        other => panic!("expected String, got {other:?}"),
    }
}

#[test]
fn fg1_lit_u64_small_value_unchanged() {
    // Regression: small u64 values still produce FilterValue::Int.
    assert!(matches!(lit_u64(0), FilterValue::Int(0)));
    assert!(matches!(lit_u64(1), FilterValue::Int(1)));
    assert!(matches!(lit_u64(u32::MAX as u64), FilterValue::Int(i) if i == u32::MAX as i64));
}

#[test]
fn lit_f64() {
    assert_wire(lit(2.72_f64), FilterValue::Float(2.72));
}

#[test]
fn lit_f32() {
    assert_wire(lit(1.5_f32), FilterValue::Float(1.5));
}

#[test]
fn lit_bool() {
    assert_wire(lit(true), FilterValue::Bool(true));
    assert_wire(lit(false), FilterValue::Bool(false));
}

#[test]
fn lit_string() {
    assert_wire(lit("hello"), FilterValue::String("hello".into()));
}

#[test]
fn lit_owned_string() {
    assert_wire(
        lit(String::from("world")),
        FilterValue::String("world".into()),
    );
}

// ── From impl msgpack round-trip ────────────────────────────────────

#[test]
fn from_i32_msgpack() {
    let fv = FilterValue::from(18_i32);
    let bytes = rmp_serde::to_vec_named(&fv).expect("serialize");
    assert_eq!(
        bytes,
        shamir_query_types::wire::codec::wire_encode(&fv).expect("wire encode")
    );
    let back: FilterValue = rmp_serde::from_slice(&bytes).expect("decode");
    assert_eq!(back, fv);
    // {2: 18}: one-entry map, variant 2 (Int), fixint payload.
    assert_eq!(bytes, [0x81, 0x02, 0x12]);
}

#[test]
fn from_f32_msgpack() {
    let fv = FilterValue::from(2.5_f32);
    let bytes = rmp_serde::to_vec_named(&fv).expect("serialize");
    assert_eq!(
        bytes,
        shamir_query_types::wire::codec::wire_encode(&fv).expect("wire encode")
    );
    let back: FilterValue = rmp_serde::from_slice(&bytes).expect("decode");
    assert_eq!(back, fv);
    // {3: f64(2.5)}: variant 3 (Float), float64 marker 0xcb.
    assert_eq!(
        bytes,
        [0x81, 0x03, 0xcb, 0x40, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00]
    );
}

#[test]
fn from_u16_msgpack() {
    let fv = FilterValue::from(500_u16);
    let bytes = rmp_serde::to_vec_named(&fv).expect("serialize");
    assert_eq!(
        bytes,
        shamir_query_types::wire::codec::wire_encode(&fv).expect("wire encode")
    );
    let back: FilterValue = rmp_serde::from_slice(&bytes).expect("decode");
    assert_eq!(back, fv);
    // {2: 500}: variant 2 (Int); 500 > 127 encodes as uint16 (0xcd).
    assert_eq!(bytes, [0x81, 0x02, 0xcd, 0x01, 0xf4]);
}

// ── null / binary ────────────────────────────────────────────────────

#[test]
fn null_value() {
    assert_wire(null(), FilterValue::Null);
}

#[test]
fn binary_value() {
    let fv = bin(vec![0xDE, 0xAD]);
    let bytes = rmp_serde::to_vec_named(&fv).expect("serialize");
    // Binary serializes as {4: bin}: variant 4, bin8 with two bytes.
    assert_eq!(bytes, [0x81, 0x04, 0xc4, 0x02, 0xde, 0xad]);
    let back: FilterValue = rmp_serde::from_slice(&bytes).expect("round-trip");
    assert_eq!(back, fv);
    let wire = shamir_query_types::wire::codec::wire_encode(&fv).expect("wire encode");
    assert_eq!(wire, bytes);
    let decoded: FilterValue =
        shamir_query_types::wire::codec::wire_decode(&wire).expect("wire decode");
    assert_eq!(decoded, fv);
}

// ── col (FieldRef) ───────────────────────────────────────────────────

#[test]
fn col_single_segment() {
    assert_wire_struct(
        col("email"),
        FilterValue::FieldRef {
            path: FieldTarget::Source(path(&["email"])),
        },
    );
}

#[test]
fn col_nested_path() {
    assert_wire_struct(
        col(["address", "zip"]),
        FilterValue::FieldRef {
            path: FieldTarget::Source(path(&["address", "zip"])),
        },
    );
}

#[test]
fn col_vec_string() {
    assert_wire_struct(
        col(vec!["a".to_owned(), "b".to_owned()]),
        FilterValue::FieldRef {
            path: FieldTarget::Source(path(&["a", "b"])),
        },
    );
}

#[test]
fn col_vec_str() {
    assert_wire_struct(
        col(vec!["x", "y"]),
        FilterValue::FieldRef {
            path: FieldTarget::Source(path(&["x", "y"])),
        },
    );
}

#[test]
fn col_slice() {
    let segments: &[&str] = &["p", "q"];
    assert_wire_struct(
        col(segments),
        FilterValue::FieldRef {
            path: FieldTarget::Source(path(&["p", "q"])),
        },
    );
}

// ── func (FnCall) ────────────────────────────────────────────────────

#[test]
fn func_simple_no_args() {
    // Numeric wire form: {9: {0: "NOW"}} (FnCall tag 9, Simple member 0).
    let fv = func_simple("NOW");
    // Structurally a Simple FnCall, not a Complex one.
    assert!(matches!(
        fv,
        FilterValue::FnCall {
            call: FnCall::Simple(_)
        }
    ));
    assert_wire(
        fv,
        FilterValue::FnCall {
            call: FnCall::Simple("NOW".into()),
        },
    );
}

#[test]
fn func_simple_distinct_from_func_empty_args() {
    // `func("NOW", [])` serializes as {"$fn":{"name":"NOW"}} (complex form);
    // `func_simple("NOW")` must serialize as the bare-string form.
    let simple_bytes = rmp_serde::to_vec_named(&func_simple("NOW")).expect("serialize");
    let complex_bytes = rmp_serde::to_vec_named(&func("NOW", [])).expect("serialize");
    assert_ne!(
        simple_bytes, complex_bytes,
        "func_simple must produce the simple wire form, not the complex one"
    );
}

#[test]
fn func_no_args() {
    assert_wire(
        func("NOW", []),
        FilterValue::FnCall {
            call: FnCall::Complex {
                name: "NOW".into(),
                args: vec![],
            },
        },
    );
}

#[test]
fn func_with_args() {
    assert_wire_struct(
        func("strings/lower", [col("email")]),
        func(
            "strings/lower",
            [FilterValue::FieldRef {
                path: FieldTarget::Source(path(&["email"])),
            }],
        ),
    );
}

#[test]
fn func_nested() {
    let inner = func("strings/upper", [col("name")]);
    let outer = func("strings/concat", [inner, lit("!")]);
    assert_wire_struct(
        outer,
        func(
            "strings/concat",
            [
                func(
                    "strings/upper",
                    [FilterValue::FieldRef {
                        path: FieldTarget::Source(path(&["name"])),
                    }],
                ),
                lit("!"),
            ],
        ),
    );
}

// ── qref / qref_all (QueryRef) ──────────────────────────────────────

#[test]
fn qref_navigates_all_then_field() {
    // Pre-FK1 this was `qref("@users", "[].id")` — alias + text path. The
    // wire form is now an op-slot reference with typed nav steps; the
    // alias is presentation-only and never reaches the DTO.
    let fv = qref_scoped(
        0,
        scope().as_ref(),
        [NavStepInput::All, NavStepInput::Key("id".to_owned())],
    )
    .expect("field resolved");
    assert_wire_struct(
        fv,
        FilterValue::QueryRef {
            reference: RefStep {
                op: OpSlot(0),
                steps: vec![NavStep::All, NavStep::Field(fid("id"))],
            },
        },
    );
}

#[test]
fn qref_uses_the_given_op_slot_verbatim() {
    let fv = qref_scoped(
        3,
        scope().as_ref(),
        [NavStepInput::All, NavStepInput::Key("id".to_owned())],
    )
    .expect("field resolved");
    match &fv {
        FilterValue::QueryRef { reference } => assert_eq!(reference.op, OpSlot(3)),
        other => panic!("expected QueryRef, got {other:?}"),
    }
}

#[test]
fn qref_all_with_slot() {
    assert_wire_struct(
        qref_all(0),
        FilterValue::QueryRef {
            reference: RefStep {
                op: OpSlot(0),
                steps: Vec::new(),
            },
        },
    );
}

#[test]
fn qref_all_other_slot() {
    assert_wire_struct(
        qref_all(2),
        FilterValue::QueryRef {
            reference: RefStep {
                op: OpSlot(2),
                steps: Vec::new(),
            },
        },
    );
}

// ── array ────────────────────────────────────────────────────────────

#[test]
fn array_via_vec() {
    let arr: Vec<FilterValue> = vec![lit(1_i64), lit("two"), lit(true)];
    let fv = FilterValue::from(arr);
    assert_wire(
        fv,
        FilterValue::Array(vec![
            FilterValue::Int(1),
            FilterValue::String("two".into()),
            FilterValue::Bool(true),
        ]),
    );
}

// ── IntoFieldPath ────────────────────────────────────────────────────

#[test]
fn into_field_path_str() {
    let p: Vec<String> = "name".into_field_path();
    assert_eq!(p, vec!["name".to_owned()]);
}

#[test]
fn into_field_path_string() {
    let p: Vec<String> = String::from("age").into_field_path();
    assert_eq!(p, vec!["age".to_owned()]);
}

#[test]
fn into_field_path_array() {
    let p: Vec<String> = ["a", "b", "c"].into_field_path();
    assert_eq!(p, vec!["a".to_owned(), "b".to_owned(), "c".to_owned()]);
}
