//! Regression tests for RV-QUERY-BUILDER-20D9732A and
//! RV-QUERY-BUILDER-7B79D840 — `Doc::set` conversion of `FilterValue` into
//! `QueryValue`.
//!
//! - 20D9732A: `Doc::set` used to `.expect()` the msgpack round-trip in a
//!   public setter. It now returns `Result<Doc, BuilderError>`, uses a
//!   `filter_value_to_query_value` fast path, and guards nesting depth.
//! - 7B79D840: literal values take the direct-converter fast path; the
//!   stored `QueryValue` must be byte-for-byte equivalent to what the old
//!   round-trip produced (for converter-supported values, both produce the
//!   same `QueryValue`).

use shamir_query_types::filter::filter_value::ReactiveEventField;
use shamir_query_types::filter::{Cond, Filter, FilterValue, FnCall, MAX_FILTER_DEPTH};
use shamir_query_types::read::{FieldId, FieldTarget, IdPath};
use shamir_query_types::write::DVal;

use crate::dict::{DictError, FieldResolver};
use crate::val::col;
use crate::write::{doc, filter_value_to_dval, BuilderError};

// ── dictionary scope ────────────────────────────────────────────────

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

fn sc() -> &'static dyn FieldResolver {
    &TestDict
}

/// How far past the limit to build pathological inputs. The guard must
/// reject with early cutoff — any depth > `MAX_FILTER_DEPTH` (64) is
/// rejected at the first stack frame processed, so the exact depth past
/// the limit is irrelevant as long as it is far beyond it. 1_000 is well
/// above the limit while remaining safe for the recursive Drop teardown of
/// the constructed tree (no custom `Drop` impls exist or will be added).
const OVERDEEP_NESTING: usize = 1_000;

/// RV-QUERY-BUILDER-20D9732A: a `FilterValue::Array` nested beyond
/// `MAX_FILTER_DEPTH` must make `Doc::set` return `Err`, not panic.
///
/// Failing-on-old mechanism: the old `Doc::set` returned `Self` and
/// `.expect()`ed the codec round-trip — this test only *compiles* against
/// the new `Result`-returning signature, and on old code the call would
/// panic inside the setter instead of yielding an `Err`.
#[test]
fn rv_query_builder_20d9732a_doc_set_deep_nesting_returns_err_not_panic() {
    let mut fv = FilterValue::Int(1);
    for _ in 0..(MAX_FILTER_DEPTH + 1) {
        fv = FilterValue::Array(vec![fv]);
    }
    let result = doc().set("deep", fv);
    match result {
        Ok(_) => panic!("nesting beyond MAX_FILTER_DEPTH must be rejected"),
        Err(e) => assert!(
            e.to_string().contains("MAX_FILTER_DEPTH"),
            "unexpected error: {e}"
        ),
    }
}

/// RV-QUERY-BUILDER-20D9732A (guard itself must be bounded): a deep
/// `FilterValue::Array` (1_000 levels, well past `MAX_FILTER_DEPTH`) must
/// make `Doc::set` return `Err` (a `FieldValueCodec` error mentioning
/// depth) WITHOUT the depth guard itself overflowing the stack.
///
/// DEPTH BOUND ARGUMENT: the guard's early cutoff is proven by the depth
/// bound itself — any depth > 64 is rejected at the first stack frame
/// processed — so the test depth only needs to exceed the limit while
/// remaining safe for the recursive Drop teardown (no custom `Drop` impls
/// exist or will be added).
///
/// Failing-on-old mechanism: the old unbounded `filter_value_depth` computed
/// the FULL depth before comparing to the limit, so the guard's own
/// recursion overflowed the stack (process abort, not `Err`) on this input.
/// DEPTH BOUND ARGUMENT (deep tests): as for [`OVERDEEP_NESTING`], the
/// guard's early cutoff is proven by the depth bound itself (any depth >
/// 64 is rejected at the first stack frame processed), so a depth that
/// only needs to exceed the limit while staying safe for recursive Drop
/// teardown suffices.
#[test]
fn rv_query_builder_20d9732a_doc_set_deep_array_guard_bounded() {
    let mut fv = FilterValue::Int(1);
    for _ in 0..OVERDEEP_NESTING {
        fv = FilterValue::Array(vec![fv]);
    }
    let result = doc().set("deep", fv);
    match result {
        Ok(_) => panic!("nesting far beyond MAX_FILTER_DEPTH must be rejected"),
        Err(e) => assert!(
            e.to_string().contains("MAX_FILTER_DEPTH"),
            "unexpected error: {e}"
        ),
    }
}

/// RV-QUERY-BUILDER-20D9732A (expression markers must not bypass the
/// guard): a `FnCall::Complex` chain nested far beyond `MAX_FILTER_DEPTH`
/// (1_000 levels — see [`OVERDEEP_NESTING`] for the bound argument) must
/// make `Doc::set` return `Err`.
///
/// Failing-on-old mechanism: the old guard treated `FnCall`/`Expr`/`Cond`
/// as leaves, so this chain passed the guard and overflowed the stack
/// (process abort) inside the recursive msgpack serialization fallback
/// instead of yielding an `Err`.
/// DEPTH BOUND ARGUMENT (deep tests): as for [`OVERDEEP_NESTING`], the
/// guard's early cutoff is proven by the depth bound itself (any depth >
/// 64 is rejected at the first stack frame processed), so a depth that
/// only needs to exceed the limit while staying safe for recursive Drop
/// teardown suffices.
#[test]
fn rv_query_builder_20d9732a_doc_set_deep_expression_chain_guarded() {
    let mut fv = FilterValue::Int(1);
    for _ in 0..OVERDEEP_NESTING {
        fv = FilterValue::FnCall {
            call: FnCall::complex("COALESCE", vec![fv]),
        };
    }
    let result = doc().set("deep_fn", fv);
    match result {
        Ok(_) => panic!("deeply nested expression chain must be rejected"),
        Err(e) => assert!(
            e.to_string().contains("MAX_FILTER_DEPTH"),
            "unexpected error: {e}"
        ),
    }
}

/// RV-QUERY-BUILDER-20D9732A (fallback path): the expression-marker
/// round-trip path is also fallible — errors surface as
/// `BuilderError::FieldValueCodec`, never a `.expect()` panic. Values the
/// converter handles go through the fast path and still succeed.
#[test]
fn rv_query_builder_20d9732a_doc_set_literal_value_returns_ok_result() {
    let d = doc()
        .set("name", "Alice")
        .unwrap()
        .set("age", 30_i64)
        .unwrap();
    let built = d.build(sc()).unwrap();
    match built {
        DVal::Map(m) => {
            assert_eq!(m.get(&fid("name")), Some(&DVal::String("Alice".into())));
            assert_eq!(m.get(&fid("age")), Some(&DVal::Int(30)));
        }
        other => panic!("expected map, got {other:?}"),
    }
}

/// RV-QUERY-BUILDER-7B79D840: for every value the converter supports,
/// `Doc::set` must store exactly the `QueryValue` the converter produces
/// (equivalence oracle against the old round-trip representation — for
/// converter-supported values the round-trip and the converter produce the
/// same `QueryValue`, including the `Binary` → `QueryValue::Bin` shape).
///
/// ORACLE LIMIT: representation equivalence is the achievable oracle —
/// these tests do NOT detect removal of the converter fast path (a
/// restored full round-trip would still pass them); the fast path itself
/// is guarded by code review / CI benches.
#[test]
fn rv_query_builder_7b79d840_doc_set_literal_matches_converter_output() {
    let cases: Vec<FilterValue> = vec![
        FilterValue::Null,
        FilterValue::Bool(true),
        FilterValue::Int(-42),
        FilterValue::Float(1.5),
        FilterValue::String("hello".to_string()),
        // Binary must survive as QueryValue::Bin, not decay to Str.
        FilterValue::Binary(vec![0xDE, 0xAD, 0xBE, 0xEF]),
        // Nested arrays, including Binary inside an array.
        FilterValue::Array(vec![
            FilterValue::Int(1),
            FilterValue::Array(vec![FilterValue::Binary(vec![1, 2, 3])]),
        ]),
    ];
    for fv in cases {
        // Equivalence oracle: the direct `FilterValue` → `DVal` converter
        // must be exactly what `Doc::set` stored.
        let expected = filter_value_to_dval(fv.clone());
        let built = doc().set("f", fv.clone()).unwrap().build(sc()).unwrap();
        match built {
            DVal::Map(m) => {
                assert_eq!(m.get(&fid("f")), Some(&expected), "mismatch for {fv:?}");
            }
            other => panic!("expected map, got {other:?}"),
        }
    }
}

/// RV-QUERY-BUILDER-7B79D840: expression markers (converter returns `None`)
/// still fall back to the msgpack round-trip and store exactly the same
/// `QueryValue` the old round-trip-only implementation stored.
///
/// ORACLE LIMIT: representation equivalence only — does not detect removal
/// of the converter fast path (full round-trip restoration would still
/// pass); the fast path is guarded by code review / CI benches.
#[test]
fn rv_query_builder_7b79d840_doc_set_expression_marker_matches_round_trip() {
    let fv = col(sc(), "email").expect("field resolved");
    assert!(matches!(fv, FilterValue::FieldRef { .. }));

    let expected = filter_value_to_dval(fv.clone());
    assert!(matches!(expected, DVal::Executable(_)));

    let built = doc().set("email_norm", fv).unwrap().build(sc()).unwrap();
    match built {
        DVal::Map(m) => assert_eq!(m.get(&fid("email_norm")), Some(&expected)),
        other => panic!("expected map, got {other:?}"),
    }
}

/// RV-QUERY-BUILDER-20D9732A (Cond's embedded condition counts toward the
/// TOTAL depth): an outer `FilterValue::Array` chain of
/// `MAX_FILTER_DEPTH - 3` levels whose innermost element is a
/// `FilterValue::Cond` whose `condition` is a nested `Filter::And` chain
/// ~5 deep must make `Doc::set` return `Err` — the condition alone is
/// legal, but the ACCUMULATED depth exceeds `MAX_FILTER_DEPTH`.
///
/// Failing-on-old mechanism: reverting the fix (old code called
/// `check_filter_depth(cond.condition.as_ref())`, which restarts at depth
/// one) makes this test fail — the condition passed as a fresh root and the
/// total depth overflow was missed, so `set` returned `Ok`.
#[test]
fn rv_query_builder_20d9732a_cond_condition_counts_toward_total_depth() {
    // A legal-on-its-own `Filter::And` chain, ~5 levels deep.
    let mut condition = Filter::Eq {
        field: FieldTarget::Source(IdPath::new(vec![fid("active")]).expect("nonempty path")),
        value: FilterValue::Bool(true),
    };
    for _ in 0..5 {
        condition = Filter::And {
            filters: vec![condition],
        };
    }

    // Outer Array chain of MAX_FILTER_DEPTH - 3 levels, Cond innermost.
    let mut fv = FilterValue::Cond {
        cond: Box::new(Cond::new(
            condition,
            FilterValue::String("t".to_string()),
            FilterValue::String("f".to_string()),
        )),
    };
    for _ in 0..(MAX_FILTER_DEPTH - 3) {
        fv = FilterValue::Array(vec![fv]);
    }

    match doc().set("total_depth", fv) {
        Ok(_) => panic!("Cond condition must count toward the accumulated MAX_FILTER_DEPTH"),
        Err(e) => assert!(
            e.to_string().contains("MAX_FILTER_DEPTH"),
            "unexpected error: {e}"
        ),
    }
}

/// A top-level reactive value is a refusal, not a stored literal
/// (field-ID wire row 4: Reactive is a guard/event builtin, never a
/// stored document value).
///
/// Failing-on-old mechanism: the old `Doc::set` matched `Reactive` only
/// at the top level of the value — the nested tests below fail against
/// the old top-level-only check, and this one pins the refusal kind.
#[test]
fn doc_set_reactive_top_level_is_refused() {
    let fv = FilterValue::Reactive {
        field: ReactiveEventField::Key,
    };
    match doc().set("f", fv) {
        Ok(_) => panic!("a reactive value must be refused"),
        Err(BuilderError::FieldValueCodec(_)) => {}
        Err(e) => panic!("unexpected error kind: {e}"),
    }
}

/// A reactive value nested inside an array must also be refused — the
/// refusal is recursive over the whole value tree.
#[test]
fn doc_set_reactive_nested_in_array_is_refused() {
    let fv = FilterValue::Array(vec![
        FilterValue::Int(1),
        FilterValue::Reactive {
            field: ReactiveEventField::Op,
        },
    ]);
    match doc().set("f", fv) {
        Ok(_) => panic!("a reactively nested value must be refused"),
        Err(BuilderError::FieldValueCodec(_)) => {}
        Err(e) => panic!("unexpected error kind: {e}"),
    }
}

/// A reactive value hidden behind a `$cond` branch or a `$fn` argument
/// must also be refused: the recursive walk covers the embedded
/// condition tree and expression arguments.
#[test]
fn doc_set_reactive_nested_in_cond_and_fncall_is_refused() {
    let cond = FilterValue::Cond {
        cond: Box::new(Cond::new(
            Filter::Eq {
                field: FieldTarget::Source(
                    IdPath::new(vec![fid("active")]).expect("nonempty path"),
                ),
                value: FilterValue::Bool(true),
            },
            FilterValue::Reactive {
                field: ReactiveEventField::Table,
            },
            FilterValue::String("f".to_string()),
        )),
    };
    match doc().set("f", cond) {
        Ok(_) => panic!("a reactive `then` branch must be refused"),
        Err(BuilderError::FieldValueCodec(_)) => {}
        Err(e) => panic!("unexpected error kind: {e}"),
    }

    let fncall = FilterValue::FnCall {
        call: FnCall::complex(
            "COALESCE",
            vec![
                FilterValue::Int(1),
                FilterValue::Reactive {
                    field: ReactiveEventField::CommitVersion,
                },
            ],
        ),
    };
    match doc().set("g", fncall) {
        Ok(_) => panic!("a reactive `$fn` argument must be refused"),
        Err(BuilderError::FieldValueCodec(_)) => {}
        Err(e) => panic!("unexpected error kind: {e}"),
    }
}
