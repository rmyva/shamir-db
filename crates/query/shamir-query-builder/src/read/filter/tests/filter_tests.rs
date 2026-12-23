//! Tests for `filter` module — every leaf constructor, free combinator,
//! and `FilterExt` smart-merge is verified against the exact wire DTO and
//! round-tripped through the canonical numeric msgpack codec (FK1: fields
//! travel as `IdPath`/`FieldId`, so the named-text `mpack!` literal shape is
//! replaced by hand-built expected `Filter`s compared after a wire
//! encode/decode round trip — same assertion strength, ID-based grammar).

use std::rc::Rc;

use shamir_query_types::filter::{Filter, FilterValue, ValueCompareOp};
use shamir_query_types::read::{FieldId, FieldTarget, IdPath, NavStep, OpSlot, RefStep};

use crate::dict::{DictError, FieldResolver, LocalFieldDictionary};
use crate::filter::*;
use crate::val::*;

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

fn path(segments: &[&str]) -> FieldTarget {
    FieldTarget::Source(
        IdPath::new(segments.iter().map(|s| fid(s)).collect()).expect("nonempty path"),
    )
}

impl FieldResolver for TestDict {
    fn field(&self, name: &str) -> Result<FieldId, DictError> {
        Ok(fid(name))
    }
}

fn scope() -> Rc<dyn FieldResolver> {
    Rc::new(TestDict)
}

// ── scoped leaf shims ────────────────────────────────────────────────
//
// Local items shadow the glob import; each shim resolves through the test
// dictionary and unwraps the typed refusal (these spellings are registered).

fn eq(field: impl IntoFieldPath, value: impl Into<FilterValue>) -> Filter {
    crate::filter::eq(scope().as_ref(), field, value).expect("field resolved")
}

fn ne(field: impl IntoFieldPath, value: impl Into<FilterValue>) -> Filter {
    crate::filter::ne(scope().as_ref(), field, value).expect("field resolved")
}

fn gt(field: impl IntoFieldPath, value: impl Into<FilterValue>) -> Filter {
    crate::filter::gt(scope().as_ref(), field, value).expect("field resolved")
}

fn gte(field: impl IntoFieldPath, value: impl Into<FilterValue>) -> Filter {
    crate::filter::gte(scope().as_ref(), field, value).expect("field resolved")
}

fn lt(field: impl IntoFieldPath, value: impl Into<FilterValue>) -> Filter {
    crate::filter::lt(scope().as_ref(), field, value).expect("field resolved")
}

fn lte(field: impl IntoFieldPath, value: impl Into<FilterValue>) -> Filter {
    crate::filter::lte(scope().as_ref(), field, value).expect("field resolved")
}

fn field_eq(field: impl IntoFieldPath, value: impl Into<FilterValue>) -> Filter {
    crate::filter::field_eq(scope().as_ref(), field, value).expect("field resolved")
}

fn in_(field: impl IntoFieldPath, values: impl IntoIterator<Item = FilterValue>) -> Filter {
    crate::filter::in_(scope().as_ref(), field, values).expect("field resolved")
}

fn not_in(field: impl IntoFieldPath, values: impl IntoIterator<Item = FilterValue>) -> Filter {
    crate::filter::not_in(scope().as_ref(), field, values).expect("field resolved")
}

fn like(field: impl IntoFieldPath, pattern: impl Into<String>) -> Filter {
    crate::filter::like(scope().as_ref(), field, pattern).expect("field resolved")
}

fn ilike(field: impl IntoFieldPath, pattern: impl Into<String>) -> Filter {
    crate::filter::ilike(scope().as_ref(), field, pattern).expect("field resolved")
}

fn regex(field: impl IntoFieldPath, pattern: impl Into<String>) -> Filter {
    crate::filter::regex(scope().as_ref(), field, pattern).expect("field resolved")
}

fn is_null(field: impl IntoFieldPath) -> Filter {
    crate::filter::is_null(scope().as_ref(), field).expect("field resolved")
}

fn is_not_null(field: impl IntoFieldPath) -> Filter {
    crate::filter::is_not_null(scope().as_ref(), field).expect("field resolved")
}

fn exists(field: impl IntoFieldPath) -> Filter {
    crate::filter::exists(scope().as_ref(), field).expect("field resolved")
}

fn not_exists(field: impl IntoFieldPath) -> Filter {
    crate::filter::not_exists(scope().as_ref(), field).expect("field resolved")
}

fn contains(field: impl IntoFieldPath, value: impl Into<FilterValue>) -> Filter {
    crate::filter::contains(scope().as_ref(), field, value).expect("field resolved")
}

fn contains_any(
    field: impl IntoFieldPath,
    values: impl IntoIterator<Item = FilterValue>,
) -> Filter {
    crate::filter::contains_any(scope().as_ref(), field, values).expect("field resolved")
}

fn contains_all(
    field: impl IntoFieldPath,
    values: impl IntoIterator<Item = FilterValue>,
) -> Filter {
    crate::filter::contains_all(scope().as_ref(), field, values).expect("field resolved")
}

fn between(
    field: impl IntoFieldPath,
    lo: impl Into<FilterValue>,
    hi: impl Into<FilterValue>,
) -> Filter {
    crate::filter::between(scope().as_ref(), field, lo, hi).expect("field resolved")
}

fn fts(field: impl IntoFieldPath, query: impl Into<String>, mode: impl Into<String>) -> Filter {
    crate::filter::fts(scope().as_ref(), field, query, mode).expect("field resolved")
}

fn vector_similarity(field: impl IntoFieldPath, query: Vec<f32>, k: u32) -> Filter {
    crate::filter::vector_similarity(scope().as_ref(), field, query, k).expect("field resolved")
}

fn computed(
    expr_op: impl Into<String>,
    field: impl IntoFieldPath,
    cmp: impl Into<String>,
    value: impl Into<FilterValue>,
) -> Filter {
    crate::filter::computed(scope().as_ref(), expr_op, field, cmp, value).expect("field resolved")
}

fn computed_with_args(
    expr_op: impl Into<String>,
    field: impl IntoFieldPath,
    expr_args: impl IntoIterator<Item = FilterValue>,
    cmp: impl Into<String>,
    value: impl Into<FilterValue>,
) -> Filter {
    crate::filter::computed_with_args(scope().as_ref(), expr_op, field, expr_args, cmp, value)
        .expect("field resolved")
}

// ── helpers ──────────────────────────────────────────────────────────

/// Encode through the canonical numeric wire codec, decode back, and assert
/// exact structural equality against the hand-built expected DTO, then
/// round-trip again and assert byte-for-byte stability.
fn assert_wire(f: Filter, expected: Filter) {
    let bytes = shamir_query_types::wire::codec::wire_encode(&f).expect("wire encode");
    let got: Filter = shamir_query_types::wire::codec::wire_decode(&bytes).expect("wire decode");
    assert_eq!(got, expected, "wire shape mismatch");
    let again = shamir_query_types::wire::codec::wire_encode(&got).expect("re-encode");
    assert_eq!(again, bytes, "round-trip mismatch");
}

fn qref_step(field: &str) -> FilterValue {
    FilterValue::QueryRef {
        reference: RefStep {
            op: OpSlot(0),
            steps: vec![NavStep::Field(fid(field))],
        },
    }
}

// ── comparison leaves ────────────────────────────────────────────────

#[test]
fn test_eq() {
    assert_wire(
        eq("status", "active"),
        Filter::Eq {
            field: path(&["status"]),
            value: FilterValue::String("active".to_owned()),
        },
    );
}

#[test]
fn test_ne() {
    assert_wire(
        ne("role", "guest"),
        Filter::Ne {
            field: path(&["role"]),
            value: FilterValue::String("guest".to_owned()),
        },
    );
}

#[test]
fn test_gt() {
    assert_wire(
        gt("age", 18_i64),
        Filter::Gt {
            field: path(&["age"]),
            value: FilterValue::Int(18),
        },
    );
}

#[test]
fn test_gte() {
    assert_wire(
        gte("score", 90_i64),
        Filter::Gte {
            field: path(&["score"]),
            value: FilterValue::Int(90),
        },
    );
}

#[test]
fn test_lt() {
    assert_wire(
        lt("price", 100.0_f64),
        Filter::Lt {
            field: path(&["price"]),
            value: FilterValue::Float(100.0),
        },
    );
}

#[test]
fn test_lte() {
    assert_wire(
        lte("qty", 5_i64),
        Filter::Lte {
            field: path(&["qty"]),
            value: FilterValue::Int(5),
        },
    );
}

// ── field_eq ─────────────────────────────────────────────────────────

#[test]
fn test_field_eq() {
    assert_wire(
        field_eq("name", "alice"),
        Filter::FieldEq {
            field: path(&["name"]),
            value: FilterValue::String("alice".to_owned()),
        },
    );
}

// ── value-vs-value comparison (#651) ─────────────────────────────────

#[test]
fn test_value_eq() {
    assert_wire(
        value_eq(1_i64, 1_i64),
        Filter::ValueCompare {
            left: FilterValue::Int(1),
            cmp: ValueCompareOp::Eq,
            right: FilterValue::Int(1),
        },
    );
}

#[test]
fn test_value_ne() {
    assert_wire(
        value_ne(1_i64, 2_i64),
        Filter::ValueCompare {
            left: FilterValue::Int(1),
            cmp: ValueCompareOp::Ne,
            right: FilterValue::Int(2),
        },
    );
}

#[test]
fn test_value_gt() {
    assert_wire(
        value_gt(100_i64, 40_i64),
        Filter::ValueCompare {
            left: FilterValue::Int(100),
            cmp: ValueCompareOp::Gt,
            right: FilterValue::Int(40),
        },
    );
}

#[test]
fn test_value_gte() {
    assert_wire(
        value_gte(100_i64, 40_i64),
        Filter::ValueCompare {
            left: FilterValue::Int(100),
            cmp: ValueCompareOp::Gte,
            right: FilterValue::Int(40),
        },
    );
}

#[test]
fn test_value_lt() {
    assert_wire(
        value_lt(10_i64, 40_i64),
        Filter::ValueCompare {
            left: FilterValue::Int(10),
            cmp: ValueCompareOp::Lt,
            right: FilterValue::Int(40),
        },
    );
}

#[test]
fn test_value_lte() {
    assert_wire(
        value_lte(10_i64, 40_i64),
        Filter::ValueCompare {
            left: FilterValue::Int(10),
            cmp: ValueCompareOp::Lte,
            right: FilterValue::Int(40),
        },
    );
}

/// `value_gte` with a `$query` ref on the LHS — the canonical `when`
/// scenario shape ("balance >= amount"), lowered to an op-slot reference
/// with a resolved field navigation step.
#[test]
fn test_value_gte_with_query_ref() {
    let left = qref_scoped(
        0,
        scope().as_ref(),
        [NavStepInput::Key("balance".to_owned())],
    )
    .expect("field resolved");
    assert_wire(
        value_gte(left, 40_i64),
        Filter::ValueCompare {
            left: qref_step("balance"),
            cmp: ValueCompareOp::Gte,
            right: FilterValue::Int(40),
        },
    );
}

// ── in / not_in ──────────────────────────────────────────────────────

#[test]
fn test_in() {
    assert_wire(
        in_(
            "role",
            ["admin", "mod"].map(|s| FilterValue::String(s.to_owned())),
        ),
        Filter::In {
            field: path(&["role"]),
            values: vec![
                FilterValue::String("admin".to_owned()),
                FilterValue::String("mod".to_owned()),
            ],
        },
    );
}

#[test]
fn test_not_in() {
    assert_wire(
        not_in(
            "status",
            ["deleted", "banned"].map(|s| FilterValue::String(s.to_owned())),
        ),
        Filter::NotIn {
            field: path(&["status"]),
            values: vec![
                FilterValue::String("deleted".to_owned()),
                FilterValue::String("banned".to_owned()),
            ],
        },
    );
}

// ── pattern matching ─────────────────────────────────────────────────

#[test]
fn test_like() {
    assert_wire(
        like("name", "Al%"),
        Filter::Like {
            field: path(&["name"]),
            pattern: "Al%".to_owned(),
        },
    );
}

#[test]
fn test_ilike() {
    assert_wire(
        ilike("email", "%@example.com"),
        Filter::ILike {
            field: path(&["email"]),
            pattern: "%@example.com".to_owned(),
        },
    );
}

#[test]
fn test_regex() {
    assert_wire(
        regex("code", "^[A-Z]{3}$"),
        Filter::Regex {
            field: path(&["code"]),
            pattern: "^[A-Z]{3}$".to_owned(),
        },
    );
}

// ── null / existence ─────────────────────────────────────────────────

#[test]
fn test_is_null() {
    assert_wire(
        is_null("deleted_at"),
        Filter::IsNull {
            field: path(&["deleted_at"]),
        },
    );
}

#[test]
fn test_is_not_null() {
    assert_wire(
        is_not_null("email"),
        Filter::IsNotNull {
            field: path(&["email"]),
        },
    );
}

#[test]
fn test_exists() {
    assert_wire(
        exists("profile"),
        Filter::Exists {
            field: path(&["profile"]),
        },
    );
}

#[test]
fn test_not_exists() {
    assert_wire(
        not_exists("legacy_field"),
        Filter::NotExists {
            field: path(&["legacy_field"]),
        },
    );
}

// ── containment ──────────────────────────────────────────────────────

#[test]
fn test_contains() {
    assert_wire(
        contains("tags", "rust"),
        Filter::Contains {
            field: path(&["tags"]),
            value: FilterValue::String("rust".to_owned()),
        },
    );
}

#[test]
fn test_contains_any() {
    assert_wire(
        contains_any(
            "tags",
            ["rust", "go"].map(|s| FilterValue::String(s.to_owned())),
        ),
        Filter::ContainsAny {
            field: path(&["tags"]),
            values: vec![
                FilterValue::String("rust".to_owned()),
                FilterValue::String("go".to_owned()),
            ],
        },
    );
}

#[test]
fn test_contains_all() {
    assert_wire(
        contains_all(
            "tags",
            ["db", "fast"].map(|s| FilterValue::String(s.to_owned())),
        ),
        Filter::ContainsAll {
            field: path(&["tags"]),
            values: vec![
                FilterValue::String("db".to_owned()),
                FilterValue::String("fast".to_owned()),
            ],
        },
    );
}

// ── between ──────────────────────────────────────────────────────────

#[test]
fn test_between() {
    assert_wire(
        between("age", 18_i64, 65_i64),
        Filter::Between {
            field: path(&["age"]),
            from: FilterValue::Int(18),
            to: FilterValue::Int(65),
        },
    );
}

// ── fts ──────────────────────────────────────────────────────────────

#[test]
fn test_fts() {
    assert_wire(
        fts("body", "hello world", "and"),
        Filter::Fts {
            field: path(&["body"]),
            query: "hello world".to_owned(),
            mode: "and".to_owned(),
            limit: None,
        },
    );
}

// ── vector_similarity ────────────────────────────────────────────────

#[test]
fn test_vector_similarity() {
    assert_wire(
        vector_similarity("embedding", vec![1.0, 0.0, 0.5], 10),
        Filter::VectorSimilarity {
            field: path(&["embedding"]),
            query: vec![1.0, 0.0, 0.5],
            k: 10,
            ef_search: None,
            oversample: None,
        },
    );
}

// ── computed (functional index) ──────────────────────────────────────

#[test]
fn test_computed_lower_eq() {
    assert_wire(
        computed("lower", "email", "eq", "alice@foo.com"),
        Filter::Computed {
            expr_op: "lower".to_owned(),
            field: path(&["email"]),
            expr_args: None,
            cmp: "eq".to_owned(),
            value: FilterValue::String("alice@foo.com".to_owned()),
        },
    );
}

#[test]
fn test_computed_with_args() {
    assert_wire(
        computed_with_args("substring", "name", [lit(0_i64), lit(3_i64)], "eq", "ali"),
        Filter::Computed {
            expr_op: "substring".to_owned(),
            field: path(&["name"]),
            expr_args: Some(vec![FilterValue::Int(0), FilterValue::Int(3)]),
            cmp: "eq".to_owned(),
            value: FilterValue::String("ali".to_owned()),
        },
    );
}

#[test]
fn test_computed_nested_field() {
    assert_wire(
        computed("lower", ["address", "city"], "eq", "ny"),
        Filter::Computed {
            expr_op: "lower".to_owned(),
            field: path(&["address", "city"]),
            expr_args: None,
            cmp: "eq".to_owned(),
            value: FilterValue::String("ny".to_owned()),
        },
    );
}

// ── free combinators ─────────────────────────────────────────────────

#[test]
fn test_and() {
    assert_wire(
        and([eq("a", "x"), gt("b", 1_i64)]),
        Filter::And {
            filters: vec![
                Filter::Eq {
                    field: path(&["a"]),
                    value: FilterValue::String("x".to_owned()),
                },
                Filter::Gt {
                    field: path(&["b"]),
                    value: FilterValue::Int(1),
                },
            ],
        },
    );
}

#[test]
fn test_or() {
    assert_wire(
        or([eq("x", true), eq("y", false)]),
        Filter::Or {
            filters: vec![
                Filter::Eq {
                    field: path(&["x"]),
                    value: FilterValue::Bool(true),
                },
                Filter::Eq {
                    field: path(&["y"]),
                    value: FilterValue::Bool(false),
                },
            ],
        },
    );
}

#[test]
fn test_not() {
    assert_wire(
        not(eq("status", "deleted")),
        Filter::Not {
            filter: Box::new(Filter::Eq {
                field: path(&["status"]),
                value: FilterValue::String("deleted".to_owned()),
            }),
        },
    );
}

// ── FilterExt smart merge ────────────────────────────────────────────

#[test]
fn ext_and_creates_pair() {
    let f = eq("a", 1_i64).and(eq("b", 2_i64));
    assert_wire(
        f,
        Filter::And {
            filters: vec![
                Filter::Eq {
                    field: path(&["a"]),
                    value: FilterValue::Int(1),
                },
                Filter::Eq {
                    field: path(&["b"]),
                    value: FilterValue::Int(2),
                },
            ],
        },
    );
}

#[test]
fn ext_and_flattens_existing_and() {
    let f = eq("a", 1_i64).and(eq("b", 2_i64)).and(eq("c", 3_i64));
    // Should be flat: And{[a,b,c]}, not And{[And{[a,b]}, c]}
    match &f {
        Filter::And { filters } => assert_eq!(filters.len(), 3),
        other => panic!("expected And, got {other:?}"),
    }
}

#[test]
fn ext_or_creates_pair() {
    let f = eq("a", 1_i64).or(eq("b", 2_i64));
    assert_wire(
        f,
        Filter::Or {
            filters: vec![
                Filter::Eq {
                    field: path(&["a"]),
                    value: FilterValue::Int(1),
                },
                Filter::Eq {
                    field: path(&["b"]),
                    value: FilterValue::Int(2),
                },
            ],
        },
    );
}

#[test]
fn ext_or_flattens_existing_or() {
    let f = eq("a", 1_i64).or(eq("b", 2_i64)).or(eq("c", 3_i64));
    match &f {
        Filter::Or { filters } => assert_eq!(filters.len(), 3),
        other => panic!("expected Or, got {other:?}"),
    }
}

#[test]
fn ext_negate() {
    let f = eq("active", true).negate();
    assert_wire(
        f,
        Filter::Not {
            filter: Box::new(Filter::Eq {
                field: path(&["active"]),
                value: FilterValue::Bool(true),
            }),
        },
    );
}

// ── nested path in leaves ────────────────────────────────────────────

#[test]
fn eq_nested_field() {
    assert_wire(
        eq(["address", "city"], "NY"),
        Filter::Eq {
            field: path(&["address", "city"]),
            value: FilterValue::String("NY".to_owned()),
        },
    );
}

// ── FilterValue::FnCall in a filter value slot ───────────────────────

#[test]
fn eq_with_func_value() {
    assert_wire(
        eq("name", func("strings/lower", [lit("ALICE")])),
        Filter::Eq {
            field: path(&["name"]),
            value: func("strings/lower", [lit("ALICE")]),
        },
    );
}

// ── complex composition ──────────────────────────────────────────────

#[test]
fn complex_and_or_not_tree() {
    // (status = 'active') AND (role = 'admin' OR vip = true)
    let f = eq("status", "active").and(or([eq("role", "admin"), eq("vip", true)]));
    assert_wire(
        f,
        Filter::And {
            filters: vec![
                Filter::Eq {
                    field: path(&["status"]),
                    value: FilterValue::String("active".to_owned()),
                },
                Filter::Or {
                    filters: vec![
                        Filter::Eq {
                            field: path(&["role"]),
                            value: FilterValue::String("admin".to_owned()),
                        },
                        Filter::Eq {
                            field: path(&["vip"]),
                            value: FilterValue::Bool(true),
                        },
                    ],
                },
            ],
        },
    );
}

// ── dictionary interplay ─────────────────────────────────────────────

#[test]
fn unknown_spelling_is_a_typed_refusal_not_a_filter() {
    let empty = LocalFieldDictionary::new();
    assert!(crate::filter::eq(&empty, "ghost", 1_i64).is_err());
    let mut dict = LocalFieldDictionary::new();
    dict.touch("ghost", FieldId::new(7).unwrap()).unwrap();
    assert!(crate::filter::eq(&dict, "ghost", 1_i64).is_ok());
    // FieldId 0 is not constructible at all — the typed refusal lives in
    // the id constructor, so the dictionary never sees a zero id.
    assert!(FieldId::new(0).is_none());
}
