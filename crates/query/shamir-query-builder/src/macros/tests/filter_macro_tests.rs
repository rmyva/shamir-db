//! Tests for the `filter!` proc-macro.

use shamir_query_types::filter::Filter;

use std::rc::Rc;

use crate::dict::{DictError, FieldResolver};
use crate::filter as filter_mod;
use crate::val::*;

/// Deterministic test dictionary (FNV-1a spelling → stable nonzero id).
#[derive(Debug, Clone, Copy, Default)]
struct TestDict;

fn fid(name: &str) -> shamir_query_types::read::FieldId {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in name.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    shamir_query_types::read::FieldId::new(hash).expect("FNV-1a hash must be nonzero")
}

impl FieldResolver for TestDict {
    fn field(&self, name: &str) -> Result<shamir_query_types::read::FieldId, DictError> {
        Ok(fid(name))
    }
}

fn sc() -> Rc<dyn FieldResolver> {
    Rc::new(TestDict)
}

/// Scoped leaf builders (unwrapped — the scope always resolves).
macro_rules! scoped_leaf {
    ($name:ident) => {
        #[allow(non_snake_case)]
        fn $name(
            field: impl IntoFieldPath,
            value: impl Into<shamir_query_types::filter::FilterValue>,
        ) -> Filter {
            filter_mod::$name(sc().as_ref(), field, value).expect("field resolved")
        }
    };
}
scoped_leaf!(eq);
scoped_leaf!(ne);
scoped_leaf!(gt);
scoped_leaf!(gte);
scoped_leaf!(lt);
scoped_leaf!(lte);
scoped_leaf!(contains);

/// Pattern leaves take a plain `Into<String>` pattern (not a `FilterValue`).
macro_rules! scoped_pattern_leaf {
    ($name:ident) => {
        #[allow(non_snake_case)]
        fn $name(field: impl IntoFieldPath, pattern: impl Into<String>) -> Filter {
            filter_mod::$name(sc().as_ref(), field, pattern).expect("field resolved")
        }
    };
}
scoped_pattern_leaf!(like);
scoped_pattern_leaf!(ilike);
scoped_pattern_leaf!(regex);

/// Array-membership leaves: values travel as an iterator of filter values.
macro_rules! scoped_values_leaf {
    ($name:ident) => {
        #[allow(non_snake_case)]
        fn $name(
            field: impl IntoFieldPath,
            values: impl IntoIterator<Item = impl Into<shamir_query_types::filter::FilterValue>>,
        ) -> Filter {
            filter_mod::$name(sc().as_ref(), field, values).expect("field resolved")
        }
    };
}
scoped_values_leaf!(contains_any);
scoped_values_leaf!(contains_all);
scoped_values_leaf!(in_);
scoped_values_leaf!(not_in);

#[allow(non_snake_case)]
fn between(
    field: impl IntoFieldPath,
    from: impl Into<shamir_query_types::filter::FilterValue>,
    to: impl Into<shamir_query_types::filter::FilterValue>,
) -> Filter {
    filter_mod::between(sc().as_ref(), field, from, to).expect("field resolved")
}

#[allow(non_snake_case)]
fn is_null(field: impl IntoFieldPath) -> Filter {
    filter_mod::is_null(sc().as_ref(), field).expect("field resolved")
}

#[allow(non_snake_case)]
fn is_not_null(field: impl IntoFieldPath) -> Filter {
    filter_mod::is_not_null(sc().as_ref(), field).expect("field resolved")
}

#[allow(non_snake_case)]
fn exists(field: impl IntoFieldPath) -> Filter {
    filter_mod::exists(sc().as_ref(), field).expect("field resolved")
}

#[allow(non_snake_case)]
fn not_exists(field: impl IntoFieldPath) -> Filter {
    filter_mod::not_exists(sc().as_ref(), field).expect("field resolved")
}

#[allow(non_snake_case)]
fn computed(
    op: &str,
    field: impl IntoFieldPath,
    cmp: &str,
    value: impl Into<shamir_query_types::filter::FilterValue>,
) -> Filter {
    filter_mod::computed(sc().as_ref(), op, field, cmp, value).expect("field resolved")
}

#[allow(non_snake_case)]
fn computed_with_args(
    op: &str,
    field: impl IntoFieldPath,
    args: impl IntoIterator<Item = shamir_query_types::filter::FilterValue>,
    cmp: &str,
    value: impl Into<shamir_query_types::filter::FilterValue>,
) -> Filter {
    filter_mod::computed_with_args(sc().as_ref(), op, field, args, cmp, value)
        .expect("field resolved")
}

#[allow(non_snake_case)]
fn fts(field: impl IntoFieldPath, query: &str, mode: &str) -> Filter {
    filter_mod::fts(sc().as_ref(), field, query, mode).expect("field resolved")
}

#[allow(non_snake_case)]
fn vector_similarity(field: impl IntoFieldPath, query: Vec<f32>, k: u32) -> Filter {
    filter_mod::vector_similarity(sc().as_ref(), field, query, k).expect("field resolved")
}

// The `filter!` proc-macro is re-exported at the crate root.
// It resolves via `::shamir_query_builder::filter::*` paths internally,
// but we invoke it as `crate::filter!(...)` (auto-resolved by Rust's
// macro namespace) or via the explicit re-export.
use crate::filter;

// ── helpers ────────────────────────────────────────────────────────

/// Compare via msgpack-decoded QueryValue (order-insensitive for structural
/// equality).
fn assert_same_wire(a: &Filter, b: &Filter) {
    // FK1: fields travel as numeric ids — compare through the canonical
    // numeric wire codec (named msgpack refuses FieldId serialization).
    let bytes_a = shamir_query_types::wire::codec::wire_encode(a).expect("encode a");
    let bytes_b = shamir_query_types::wire::codec::wire_encode(b).expect("encode b");
    let ja: Filter = shamir_query_types::wire::codec::wire_decode(&bytes_a).expect("decode a");
    let jb: Filter = shamir_query_types::wire::codec::wire_decode(&bytes_b).expect("decode b");
    assert_eq!(
        ja, jb,
        "wire shape mismatch:\n  left:  {ja:?}\n  right: {jb:?}"
    );
}

// ── basic comparisons ──────────────────────────────────────────────

#[test]
fn filter_eq_string() {
    let from_macro = filter!(sc(); status == "active").unwrap();
    let from_builder = eq("status", "active");
    assert_same_wire(&from_macro, &from_builder);
}

#[test]
fn filter_ne() {
    let from_macro = filter!(sc(); role != "guest").unwrap();
    let from_builder = ne("role", "guest");
    assert_same_wire(&from_macro, &from_builder);
}

#[test]
fn filter_gt() {
    let from_macro = filter!(sc(); age > 18).unwrap();
    let from_builder = gt("age", 18);
    assert_same_wire(&from_macro, &from_builder);
}

#[test]
fn filter_gte() {
    let from_macro = filter!(sc(); score >= 90).unwrap();
    let from_builder = gte("score", 90);
    assert_same_wire(&from_macro, &from_builder);
}

#[test]
fn filter_lt() {
    let from_macro = filter!(sc(); price < 100.0_f64).unwrap();
    let from_builder = lt("price", 100.0_f64);
    assert_same_wire(&from_macro, &from_builder);
}

#[test]
fn filter_lte() {
    let from_macro = filter!(sc(); qty <= 5).unwrap();
    let from_builder = lte("qty", 5);
    assert_same_wire(&from_macro, &from_builder);
}

// ── logical: && and || ─────────────────────────────────────────────

#[test]
fn filter_and_two() {
    let from_macro = filter!(sc(); status == "active" && age > 18).unwrap();
    let from_builder = filter_mod::and([eq("status", "active"), gt("age", 18)]);
    assert_same_wire(&from_macro, &from_builder);
}

#[test]
fn filter_or_two() {
    let from_macro = filter!(sc(); role == "admin" || vip == true).unwrap();
    let from_builder = filter_mod::or([eq("role", "admin"), eq("vip", true)]);
    assert_same_wire(&from_macro, &from_builder);
}

// ── negation ───────────────────────────────────────────────────────

#[test]
fn filter_not() {
    let from_macro = filter!(sc(); !(status == "deleted")).unwrap();
    let from_builder = filter_mod::not(eq("status", "deleted"));
    assert_same_wire(&from_macro, &from_builder);
}

// ── precedence: && binds tighter than || ───────────────────────────

#[test]
fn filter_precedence_or_and() {
    // `a || b && c` parses as `a || (b && c)` by Rust precedence.
    let from_macro = filter!(sc(); x == 1 || y == 2 && z == 3).unwrap();
    let from_builder = filter_mod::or([eq("x", 1), filter_mod::and([eq("y", 2), eq("z", 3)])]);
    assert_same_wire(&from_macro, &from_builder);
}

#[test]
fn filter_precedence_parens_override() {
    // `(a || b) && c` — parens force OR to bind first.
    let from_macro = filter!(sc(); (x == 1 || y == 2) && z == 3).unwrap();
    let from_builder = filter_mod::and([filter_mod::or([eq("x", 1), eq("y", 2)]), eq("z", 3)]);
    assert_same_wire(&from_macro, &from_builder);
}

// ── nested field path ──────────────────────────────────────────────

#[test]
fn filter_nested_field() {
    let from_macro = filter!(sc(); address.city == "NYC").unwrap();
    let from_builder = eq(["address", "city"], "NYC");
    assert_same_wire(&from_macro, &from_builder);
}

// ── RHS expressions: func / col ────────────────────────────────────

#[test]
fn filter_func_rhs() {
    let from_macro = filter!(sc(); name == func("strings/lower", [lit("ALICE")])).unwrap();
    let from_builder = eq("name", func("strings/lower", [lit("ALICE")]));
    assert_same_wire(&from_macro, &from_builder);
}

// ── complex composition from the spec ──────────────────────────────

#[test]
fn filter_complex_spec_example() {
    // status == "active" && (role == "admin" || vip == true) && age > 18
    let from_macro =
        filter!(sc(); status == "active" && (role == "admin" || vip == true) && age > 18).unwrap();

    // The macro lowers `a && b && c` (left-assoc) as `and([and([a, b]), c])`.
    let expected = filter_mod::and([
        filter_mod::and([
            eq("status", "active"),
            filter_mod::or([eq("role", "admin"), eq("vip", true)]),
        ]),
        gt("age", 18),
    ]);
    assert_same_wire(&from_macro, &expected);
}

// ── wire shape snapshot ─────────────────────────────────────────────

#[test]
fn filter_wire_msgpack_snapshot() {
    let f = filter!(sc(); status == "active" && age > 18).unwrap();
    // FK1: fields travel as numeric ids — the named-msgpack snapshot is
    // replaced by the canonical numeric wire codec with exact typed `Filter`
    // equality against the hand-built expected filter (same assertion
    // strength; the numeric ids for `status`/`age` are the FNV-1a ids of
    // this test dictionary).
    let bytes = shamir_query_types::wire::codec::wire_encode(&f).expect("encode");
    let got: Filter = shamir_query_types::wire::codec::wire_decode(&bytes).expect("decode");
    let expected = filter_mod::and([eq("status", "active"), gt("age", 18)]);
    assert_eq!(got, expected, "wire shape mismatch");
    let again = shamir_query_types::wire::codec::wire_encode(&got).expect("re-encode");
    assert_eq!(bytes, again, "wire encoding must be canonical");
    // The textual spellings must never travel.
    let text = String::from_utf8_lossy(&bytes).to_string();
    assert!(!text.contains("status"), "textual keys must not travel");
    assert!(!text.contains("age"), "textual keys must not travel");
}

// ── predicate-call forms ──────────────────────────────────────────

#[test]
fn filter_like() {
    let from_macro = filter!(sc(); like(name, "Al%")).unwrap();
    let from_builder = like("name", "Al%");
    assert_same_wire(&from_macro, &from_builder);
}

#[test]
fn filter_ilike() {
    let from_macro = filter!(sc(); ilike(name, "al%")).unwrap();
    let from_builder = ilike("name", "al%");
    assert_same_wire(&from_macro, &from_builder);
}

#[test]
fn filter_regex_predicate() {
    let from_macro = filter!(sc(); regex(email, "^admin@")).unwrap();
    let from_builder = regex("email", "^admin@");
    assert_same_wire(&from_macro, &from_builder);
}

#[test]
fn filter_is_null() {
    let from_macro = filter!(sc(); is_null(email)).unwrap();
    let from_builder = is_null("email");
    assert_same_wire(&from_macro, &from_builder);
}

#[test]
fn filter_is_not_null() {
    let from_macro = filter!(sc(); is_not_null(phone)).unwrap();
    let from_builder = is_not_null("phone");
    assert_same_wire(&from_macro, &from_builder);
}

#[test]
fn filter_exists_predicate() {
    let from_macro = filter!(sc(); exists(avatar)).unwrap();
    let from_builder = exists("avatar");
    assert_same_wire(&from_macro, &from_builder);
}

#[test]
fn filter_not_exists_predicate() {
    let from_macro = filter!(sc(); not_exists(deleted_at)).unwrap();
    let from_builder = not_exists("deleted_at");
    assert_same_wire(&from_macro, &from_builder);
}

#[test]
fn filter_contains_predicate() {
    let from_macro = filter!(sc(); contains(tags, "rust")).unwrap();
    let from_builder = contains("tags", "rust");
    assert_same_wire(&from_macro, &from_builder);
}

#[test]
fn filter_contains_any_predicate() {
    let from_macro = filter!(sc(); contains_any(tags, ["rust", "python"])).unwrap();
    let from_builder = contains_any("tags", ["rust", "python"]);
    assert_same_wire(&from_macro, &from_builder);
}

#[test]
fn filter_contains_all_predicate() {
    let from_macro = filter!(sc(); contains_all(perms, ["read", "write"])).unwrap();
    let from_builder = contains_all("perms", ["read", "write"]);
    assert_same_wire(&from_macro, &from_builder);
}

#[test]
fn filter_in_predicate() {
    let from_macro = filter!(sc(); in_(role, ["admin", "mod"])).unwrap();
    let from_builder = in_("role", ["admin", "mod"]);
    assert_same_wire(&from_macro, &from_builder);
}

#[test]
fn filter_not_in_predicate() {
    let from_macro = filter!(sc(); not_in(status, ["banned", "deleted"])).unwrap();
    let from_builder = not_in("status", ["banned", "deleted"]);
    assert_same_wire(&from_macro, &from_builder);
}

#[test]
fn filter_between_predicate() {
    let from_macro = filter!(sc(); between(age, 18, 65)).unwrap();
    let from_builder = between("age", 18, 65);
    assert_same_wire(&from_macro, &from_builder);
}

#[test]
fn filter_fts_predicate() {
    let from_macro = filter!(sc(); fts(content, "hello world", "match")).unwrap();
    let from_builder = fts("content", "hello world", "match");
    assert_same_wire(&from_macro, &from_builder);
}

#[test]
fn filter_vector_similarity_predicate() {
    let from_macro =
        filter!(sc(); vector_similarity(embedding, vec![0.1_f32, 0.2, 0.3], 10)).unwrap();
    let from_builder = vector_similarity("embedding", vec![0.1_f32, 0.2, 0.3], 10);
    assert_same_wire(&from_macro, &from_builder);
}

// ── dotted field in predicates ────────────────────────────────────

#[test]
fn filter_like_dotted_field() {
    let from_macro = filter!(sc(); like(address.street, "Main%")).unwrap();
    let from_builder = like(["address", "street"], "Main%");
    assert_same_wire(&from_macro, &from_builder);
}

#[test]
fn filter_is_null_dotted_field() {
    let from_macro = filter!(sc(); is_null(profile.bio)).unwrap();
    let from_builder = is_null(["profile", "bio"]);
    assert_same_wire(&from_macro, &from_builder);
}

// ── predicates composed with &&/||/! ──────────────────────────────

#[test]
fn filter_predicate_composite() {
    let from_macro = filter!(sc();
        like(name, "Al%")
            && (in_(role, ["admin", "mod"]) || is_null(email))
            && between(age, 18, 65)
    )
    .unwrap();
    let from_builder = filter_mod::and([
        filter_mod::and([
            like("name", "Al%"),
            filter_mod::or([in_("role", ["admin", "mod"]), is_null("email")]),
        ]),
        between("age", 18, 65),
    ]);
    assert_same_wire(&from_macro, &from_builder);
}

#[test]
fn filter_negated_predicate() {
    let from_macro = filter!(sc(); !is_null(email) && age > 18).unwrap();
    let from_builder = filter_mod::and([filter_mod::not(is_null("email")), gt("age", 18)]);
    assert_same_wire(&from_macro, &from_builder);
}

#[test]
fn filter_predicate_mixed_with_comparison() {
    let from_macro = filter!(sc(); like(name, "Al%") && age > 18 && !is_null(email)).unwrap();
    let from_builder = filter_mod::and([
        filter_mod::and([like("name", "Al%"), gt("age", 18)]),
        filter_mod::not(is_null("email")),
    ]);
    assert_same_wire(&from_macro, &from_builder);
}

// ── RHS func call stays as value expr (not predicate) ─────────────

#[test]
fn filter_func_rhs_not_treated_as_predicate() {
    // When a Call appears on the RHS of a comparison, it's a value expr.
    let from_macro = filter!(sc(); name == func("strings/lower", [lit("ALICE")])).unwrap();
    let from_builder = eq("name", func("strings/lower", [lit("ALICE")]));
    assert_same_wire(&from_macro, &from_builder);
}

// ── computed predicates ────────────────────────────────────────────

#[test]
fn filter_computed() {
    let from_macro = filter!(sc(); computed("lower", email, "eq", "alice@foo.com")).unwrap();
    let from_builder = computed("lower", "email", "eq", "alice@foo.com");
    assert_same_wire(&from_macro, &from_builder);
}

#[test]
fn filter_computed_dotted_field() {
    let from_macro = filter!(sc(); computed("lower", address.city, "eq", "ny")).unwrap();
    let from_builder = computed("lower", ["address", "city"], "eq", "ny");
    assert_same_wire(&from_macro, &from_builder);
}

#[test]
fn filter_computed_with_args() {
    let from_macro = filter!(sc(); computed_with_args(
        "substring",
        name,
        [lit(0_i64), lit(3_i64)],
        "eq",
        "ali"
    ))
    .unwrap();
    let from_builder =
        computed_with_args("substring", "name", [lit(0_i64), lit(3_i64)], "eq", "ali");
    assert_same_wire(&from_macro, &from_builder);
}

#[test]
fn filter_computed_in_conjunction() {
    let from_macro =
        filter!(sc(); computed("lower", email, "eq", "alice@foo.com") && age > 18).unwrap();
    let from_builder = filter_mod::and([
        computed("lower", "email", "eq", "alice@foo.com"),
        gt("age", 18),
    ]);
    assert_same_wire(&from_macro, &from_builder);
}

// ── fts with contains_any composition ─────────────────────────────

#[test]
fn filter_fts_and_contains_any() {
    let from_macro =
        filter!(sc(); fts(body, "rust async", "phrase") && contains_any(tags, ["tutorial", "guide"])).unwrap();
    let from_builder = filter_mod::and([
        fts("body", "rust async", "phrase"),
        contains_any("tags", ["tutorial", "guide"]),
    ]);
    assert_same_wire(&from_macro, &from_builder);
}
