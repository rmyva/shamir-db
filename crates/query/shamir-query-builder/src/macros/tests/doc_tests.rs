//! Tests for the `doc!` macro (FK1: builds a [`Doc`] whose textual keys
//! lower to id-keyed `DVal` maps through an explicit dictionary scope).

use std::rc::Rc;

use shamir_query_types::read::FieldId;
use shamir_query_types::write::DVal;

use crate::dict::{DictError, FieldResolver};
use crate::val::col;
use crate::write::doc;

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

fn scope() -> Rc<dyn FieldResolver> {
    Rc::new(TestDict)
}

/// Scoped field ref value for `doc!` bodies.
fn colv(name: &str) -> shamir_query_types::filter::FilterValue {
    col(sc(), name).expect("field resolved")
}

#[test]
fn doc_macro_simple() {
    let from_macro = doc! {
        "a" => 1,
        "b" => colv("x"),
    }
    .build(sc())
    .unwrap();

    let from_builder = doc()
        .set("a", 1)
        .unwrap()
        .set("b", colv("x"))
        .unwrap()
        .build(sc())
        .unwrap();

    assert_eq!(from_macro, from_builder);
    match from_macro {
        DVal::Map(m) => {
            assert_eq!(m.get(&fid("a")), Some(&DVal::Int(1)));
            assert!(matches!(m.get(&fid("b")), Some(DVal::Executable(_))));
        }
        other => panic!("expected id-keyed map, got {other:?}"),
    }
}

#[test]
fn doc_macro_empty() {
    let from_macro = doc! {}.build(sc()).unwrap();
    let from_builder = doc().build(sc()).unwrap();
    assert_eq!(from_macro, from_builder);
    match from_macro {
        DVal::Map(m) => assert!(m.is_empty()),
        other => panic!("expected empty map, got {other:?}"),
    }
}

#[test]
fn doc_macro_trailing_comma() {
    let from_macro = doc! {
        "k" => "v",
    }
    .build(sc())
    .unwrap();

    let from_builder = doc().set("k", "v").unwrap().build(sc()).unwrap();
    assert_eq!(from_macro, from_builder);
}

/// The built record round-trips through the crate's numeric wire codec and
/// never leaks the textual field spellings.
#[test]
fn doc_macro_numeric_wire_round_trip() {
    // A write-slot record may only carry literal DVal leaves; scalar docs
    // round-trip through the numeric wire codec without leaking spellings.
    let d = doc! {
        "a" => 1,
        "b" => "v",
    };
    let built = d.build(sc()).unwrap();
    let bytes = shamir_query_types::wire::codec::wire_encode(&built).expect("wire encode");
    let back: DVal = shamir_query_types::wire::codec::wire_decode(&bytes).expect("wire decode");
    assert_eq!(back, built, "round-trip mismatch");

    let text = String::from_utf8_lossy(&bytes).to_string();
    assert!(!text.contains(r#""a""#), "textual keys must not travel");
    assert!(!text.contains(r#""b""#), "textual keys must not travel");

    // An operand node (reactive column reference) is refused in the
    // write-slot encoding — the wire never accepts executable leaves.
    let operand = doc! {
        "a" => 1,
        "b" => colv("x"),
    }
    .build(sc())
    .unwrap();
    assert!(
        shamir_query_types::wire::codec::wire_encode(&operand).is_err(),
        "operand node must be refused in a write slot"
    );
}

/// An unknown spelling is a typed refusal from `Doc::build` — the `doc!`
/// macro itself never allocates or hides the refusal (it surfaces at the
/// explicit `build(scope)` step).
#[test]
fn doc_macro_unknown_spelling_refuses_build() {
    let d = doc! {
        "mystery" => colv("x"),
    };
    let empty = crate::dict::LocalFieldDictionary::new();
    let err = d.clone().build(&empty).unwrap_err();
    assert!(
        err.to_string().contains("unknown field spelling"),
        "expected dictionary refusal, got {err:?}"
    );
    // The bound scope still resolves the same doc.
    assert!(d.build(sc()).is_ok());
}

// Keep `scope()` exercised (used by downstream doc-macro examples).
#[allow(dead_code)]
fn _scope_used() -> Rc<dyn FieldResolver> {
    scope()
}
