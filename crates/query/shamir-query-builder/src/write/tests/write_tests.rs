//! Tests for the `write` module — Doc, Insert, Update, Upsert, Delete.
//!
//! FK1 migration: records lower to id-keyed `DVal` maps (`K(F)` BIN keys)
//! encoded as id-keyed storage MessagePack; each builder's DTO is verified
//! structurally and round-tripped through this crate's numeric wire codec.
//!
//! Multi-field record assertions check individual field IDs rather than full
//! structural equality because insertion order is preserved but we do not
//! rely on a specific key ordering for the assertions.

use std::rc::Rc;

use shamir_query_types::read::{FieldId, FieldTarget, IdPath};
use shamir_query_types::write::{DVal, InsertOp};

use crate::dict::{DictError, FieldResolver};
use crate::filter;
use crate::val;
use crate::write::*;

// ── dictionary scope ────────────────────────────────────────────────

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

fn src(segments: &[&str]) -> FieldTarget {
    FieldTarget::Source(path(segments))
}

impl FieldResolver for TestDict {
    fn field(&self, name: &str) -> Result<FieldId, DictError> {
        Ok(fid(name))
    }
}

fn scope() -> Rc<dyn FieldResolver> {
    Rc::new(TestDict)
}

fn sc() -> &'static dyn FieldResolver {
    &TestDict
}

/// Scoped leaf equality (returns the built `Filter`).
fn feq(
    field: &str,
    value: impl Into<shamir_query_types::filter::FilterValue>,
) -> shamir_query_types::filter::Filter {
    filter::eq(sc(), field, value).expect("field resolved")
}

/// Encode a record through the numeric wire codec and decode it back to a
/// `DVal` (the same lowering the batch validator performs).
fn decode_row(op: &InsertOp, index: usize) -> DVal {
    shamir_query_types::wire::codec::wire_decode(op.records_idmsgpack[index].as_ref())
        .expect("record decodes as DVal")
}

/// Round-trip a DTO through the numeric wire codec.
fn wire_round_trip<T>(dto: &T) -> T
where
    T: serde::Serialize + serde::de::DeserializeOwned + PartialEq + std::fmt::Debug,
{
    let bytes = shamir_query_types::wire::codec::wire_encode(dto).expect("wire encode");
    let back: T = shamir_query_types::wire::codec::wire_decode(&bytes).expect("wire decode");
    assert_eq!(back, *dto, "round-trip mismatch");
    back
}

// ============================================================================
// Doc
// ============================================================================

#[test]
fn doc_empty() {
    let d = doc().build(sc()).unwrap();
    match d {
        DVal::Map(m) => assert!(m.is_empty()),
        other => panic!("expected empty map, got {other:?}"),
    }
}

#[test]
fn doc_literal_fields() {
    let d = doc()
        .set("name", "Alice")
        .unwrap()
        .set("age", 30)
        .unwrap()
        .build(sc())
        .unwrap();
    match d {
        DVal::Map(m) => {
            assert_eq!(m.get(&fid("name")), Some(&DVal::String("Alice".into())));
            assert_eq!(m.get(&fid("age")), Some(&DVal::Int(30)));
        }
        other => panic!("expected map, got {other:?}"),
    }
}

#[test]
fn doc_nested_literal() {
    let address = DVal::Map({
        let mut m = shamir_collections::new_map();
        m.insert(fid("city"), DVal::String("NY".into()));
        m.insert(fid("zip"), DVal::String("10001".into()));
        m
    });
    let d = doc()
        .set_dval("address", address.clone())
        .build(sc())
        .unwrap();
    match d {
        DVal::Map(m) => assert_eq!(m.get(&fid("address")), Some(&address)),
        other => panic!("expected map, got {other:?}"),
    }
}

#[test]
fn doc_set_expr_fn_call() {
    let email = val::col(sc(), "email").expect("field resolved");
    let d = doc()
        .set("email_norm", val::func("strings/lower", [email]))
        .unwrap()
        .build(sc())
        .unwrap();
    match d {
        DVal::Map(m) => match m.get(&fid("email_norm")) {
            Some(DVal::Executable(shamir_query_types::filter::FilterValue::FnCall { call })) => {
                let shamir_query_types::filter::FnCall::Complex { name, args } = call else {
                    panic!("expected complex fn call, got {call:?}");
                };
                assert_eq!(name, "strings/lower");
                assert_eq!(
                    args,
                    &[shamir_query_types::filter::FilterValue::FieldRef {
                        path: src(&["email"]),
                    }][..]
                );
            }
            other => panic!("expected executable fn call, got {other:?}"),
        },
        other => panic!("expected map, got {other:?}"),
    }
}

#[test]
fn doc_set_expr_field_ref() {
    let source = val::col(sc(), "source").expect("field resolved");
    let d = doc().set("copy", source).unwrap().build(sc()).unwrap();
    match d {
        DVal::Map(m) => match m.get(&fid("copy")) {
            Some(DVal::Executable(shamir_query_types::filter::FilterValue::FieldRef { path })) => {
                assert_eq!(path, &src(&["source"]));
            }
            other => panic!("expected executable field ref, got {other:?}"),
        },
        other => panic!("expected map, got {other:?}"),
    }
}

#[test]
fn doc_set_expr_query_ref() {
    // Cross-query ref: numeric op slot 2 with a [0].id navigation tail.
    let r = val::qref(
        2,
        sc(),
        [
            val::NavStepInput::Index(0),
            val::NavStepInput::Key("id".to_string()),
        ],
    )
    .expect("field resolved");
    let d = doc().set("user_id", r).unwrap().build(sc()).unwrap();
    match d {
        DVal::Map(m) => match m.get(&fid("user_id")) {
            Some(DVal::Executable(shamir_query_types::filter::FilterValue::QueryRef {
                reference,
            })) => {
                use shamir_query_types::read::OpSlot;
                assert_eq!(reference.op, OpSlot(2));
                assert_eq!(
                    reference.steps,
                    vec![
                        shamir_query_types::read::NavStep::Index(0),
                        shamir_query_types::read::NavStep::Field(fid("id")),
                    ],
                );
            }
            other => panic!("expected executable query ref, got {other:?}"),
        },
        other => panic!("expected map, got {other:?}"),
    }
}

// ============================================================================
// Insert
// ============================================================================

#[test]
fn insert_single_row_literal() {
    let op = insert("users")
        .row(doc().set("name", "Alice").unwrap())
        .build(sc())
        .unwrap();
    assert_eq!(op.insert_into.table, "users");
    assert_eq!(op.records_idmsgpack.len(), 1);
    match decode_row(&op, 0) {
        DVal::Map(m) => {
            assert_eq!(m.get(&fid("name")), Some(&DVal::String("Alice".into())));
        }
        other => panic!("expected record map, got {other:?}"),
    }
    wire_round_trip(&op);
}

#[test]
fn insert_with_doc() {
    let op = insert("users")
        .row(doc().set("name", "Alice").unwrap().set("age", 25).unwrap())
        .build(sc())
        .unwrap();
    assert_eq!(op.records_idmsgpack.len(), 1);
    match decode_row(&op, 0) {
        DVal::Map(m) => {
            assert_eq!(m.get(&fid("name")), Some(&DVal::String("Alice".into())));
            assert_eq!(m.get(&fid("age")), Some(&DVal::Int(25)));
        }
        other => panic!("expected record map, got {other:?}"),
    }
    wire_round_trip(&op);
}

/// The key test from the task spec: computed write value with a `$fn`.
#[test]
fn insert_computed_fn_value() {
    let email = val::col(sc(), "email").expect("field resolved");
    let op = insert("users")
        .row(
            doc()
                .set("email", "A@X.COM")
                .unwrap()
                .set("email_norm", val::func("strings/lower", [email]))
                .unwrap(),
        )
        .build(sc())
        .unwrap();
    // The literal field travels as data; the computed field survives as an
    // executable template inside the encoded record.
    match decode_row(&op, 0) {
        DVal::Map(m) => {
            assert_eq!(m.get(&fid("email")), Some(&DVal::String("A@X.COM".into())));
            match m.get(&fid("email_norm")) {
                Some(DVal::Executable(shamir_query_types::filter::FilterValue::FnCall {
                    call,
                })) => {
                    let shamir_query_types::filter::FnCall::Complex { name, .. } = call else {
                        panic!("expected complex fn call, got {call:?}");
                    };
                    assert_eq!(name, "strings/lower");
                }
                other => panic!("expected executable fn call, got {other:?}"),
            }
        }
        other => panic!("expected record map, got {other:?}"),
    }
    wire_round_trip(&op);
}

#[test]
fn insert_multiple_rows() {
    let op = insert("items")
        .rows(vec![doc().set("a", 1).unwrap(), doc().set("a", 2).unwrap()])
        .build(sc())
        .unwrap();
    assert_eq!(op.records_idmsgpack.len(), 2);
    for (i, expected) in [1i64, 2].into_iter().enumerate() {
        match decode_row(&op, i) {
            DVal::Map(m) => assert_eq!(m.get(&fid("a")), Some(&DVal::Int(expected))),
            other => panic!("expected record map, got {other:?}"),
        }
    }
    wire_round_trip(&op);
}

#[test]
fn insert_with_repo() {
    let op = Insert::with_repo("hot", "sessions")
        .row(doc().set("token", "abc").unwrap())
        .build(sc())
        .unwrap();
    assert_eq!(op.insert_into.repo, "hot");
    assert_eq!(op.insert_into.table, "sessions");
}

/// `row_idmsgpack` carries id-keyed bytes through build() and the wire,
/// coexisting with literal `row()` records.
#[test]
fn insert_row_idmsgpack_wire() {
    // One id-keyed record encoding {"name": "alice"} with K(F) BIN keys.
    let raw = shamir_query_types::wire::codec::wire_encode(&{
        let mut m = shamir_collections::new_map::<FieldId, DVal>();
        m.insert(fid("name"), DVal::String("alice".into()));
        DVal::Map(m)
    })
    .unwrap();
    let op = insert("users")
        .row(doc().set("id", 1).unwrap())
        .row_idmsgpack(raw.clone())
        .build(sc())
        .unwrap();
    assert_eq!(op.records_idmsgpack.len(), 2);
    // Declaration order: textual rows first, then the pass-through record.
    assert_eq!(op.records_idmsgpack[1].as_ref(), raw.as_slice());

    // Serializes as msgpack bin (0xc4), not seq-of-u8; round-trips equal.
    // FK1: InsertOp travels only under the numeric wire codec.
    let bytes = shamir_query_types::wire::codec::wire_encode(&op).unwrap();
    assert!(
        bytes.contains(&0xc4),
        "idmsgpack must serialize as bin8: {bytes:x?}"
    );
    let back: InsertOp = shamir_query_types::wire::codec::wire_decode(&bytes).unwrap();
    assert_eq!(op, back);
}

/// Absent records_idmsgpack omitted from wire (skip_serializing_if).
#[test]
fn insert_no_idmsgpack_absent_in_wire() {
    // `build` always produces at least one record per row; the "absent"
    // scenario is the raw DTO with no rows at all.
    let op = InsertOp {
        insert_into: shamir_query_types::TableRef::new("users"),
        records_idmsgpack: Vec::new(),
        select: None,
        on_conflict: None,
    };
    assert!(op.records_idmsgpack.is_empty());
    // FK1: absence travels as a skipped key under the numeric wire codec;
    // a nil placeholder would decode to Some(..) or fail strict decode.
    let bytes = shamir_query_types::wire::codec::wire_encode(&op).unwrap();
    let back: InsertOp = shamir_query_types::wire::codec::wire_decode(&bytes).unwrap();
    assert!(back.records_idmsgpack.is_empty(), "must decode as absent");
    let mut with_row = op.clone();
    // A valid numeric record: map(1) with canonical BIN key field id 1
    // (`K(F)` = 0xc4 0x01 0x01) and value 2.
    with_row.records_idmsgpack = vec![shamir_query_types::write::ByteBuf::from(vec![
        0x81, 0xc4, 0x01, 0x01, 0x02,
    ])];
    let with_row_bytes = shamir_query_types::wire::codec::wire_encode(&with_row).unwrap();
    assert_ne!(
        bytes, with_row_bytes,
        "an empty record list must not encode identically to a populated one"
    );
}

// ============================================================================
// Update
// ============================================================================

#[test]
fn update_basic() {
    let op = update("users")
        .where_(feq("id", 1_i64))
        .set(doc().set("name", "Bob").unwrap())
        .scoped(scope())
        .build()
        .unwrap();
    assert_eq!(op.update.table, "users");
    assert!(op.where_clause.is_some());
    match &op.set {
        DVal::Map(m) => {
            assert_eq!(m.get(&fid("name")), Some(&DVal::String("Bob".into())));
        }
        other => panic!("expected set map, got {other:?}"),
    }
    assert!(op.select.is_none());
    wire_round_trip(&op);
}

#[test]
fn update_with_returning_all() {
    let op = update("users")
        .where_(feq("id", 1_i64))
        .set(doc().set("active", false).unwrap())
        .returning(UpdateReturnMode::All)
        .scoped(scope())
        .build()
        .unwrap();
    let select = op.select.clone().expect("select present");
    assert_eq!(select.return_mode, UpdateReturnMode::All);
    assert!(select.fields.is_none());
    wire_round_trip(&op);
}

#[test]
fn update_with_returning_fields() {
    let op = update("users")
        .where_(feq("id", 1_i64))
        .set(doc().set("name", "X").unwrap())
        .returning_fields(UpdateReturnMode::Changed, sc(), ["id", "name"])
        .unwrap()
        .scoped(scope())
        .build()
        .unwrap();
    let select = op.select.clone().expect("select present");
    assert_eq!(select.return_mode, UpdateReturnMode::Changed);
    assert_eq!(
        select.fields,
        Some(vec![
            FieldTarget::Source(path(&["id"])),
            FieldTarget::Source(path(&["name"])),
        ])
    );
    wire_round_trip(&op);
}

#[test]
fn update_with_repo() {
    let op = Update::with_repo("hot", "sessions")
        .set(doc().set("renewed", true).unwrap())
        .scoped(scope())
        .build()
        .unwrap();
    assert_eq!(op.update.repo, "hot");
    assert_eq!(op.update.table, "sessions");
}

#[test]
fn update_no_where() {
    // An update without where is valid (updates all records).
    let op = update("users")
        .set(doc().set("active", false).unwrap())
        .scoped(scope())
        .build()
        .unwrap();
    assert!(op.where_clause.is_none());
}

// ============================================================================
// Upsert (SetOp)
// ============================================================================

#[test]
fn upsert_basic() {
    let op = upsert("cache")
        .key_scalar("session:abc")
        .value(doc().set("data", "payload").unwrap())
        .scoped(scope())
        .build()
        .unwrap();
    assert_eq!(op.set.table, "cache");
    assert_eq!(op.key, DVal::String("session:abc".into()));
    match &op.value {
        DVal::Map(m) => {
            assert_eq!(m.get(&fid("data")), Some(&DVal::String("payload".into())));
        }
        other => panic!("expected value map, got {other:?}"),
    }
    wire_round_trip(&op);
}

#[test]
fn upsert_with_repo() {
    let op = Upsert::with_repo("hot", "kv")
        .key_scalar("k1")
        .value(doc().set("v", 42).unwrap())
        .scoped(scope())
        .build()
        .unwrap();
    assert_eq!(op.set.repo, "hot");
    assert_eq!(op.key, DVal::String("k1".into()));
    match &op.value {
        DVal::Map(m) => assert_eq!(m.get(&fid("v")), Some(&DVal::Int(42))),
        other => panic!("expected value map, got {other:?}"),
    }
    wire_round_trip(&op);
}

#[test]
fn upsert_with_doc_value() {
    // Document key: lowered through the dictionary scope to an id-keyed map.
    let op = upsert("users")
        .key(doc().set("email", "a@x.com").unwrap())
        .value(doc().set("name", "Alice").unwrap().set("age", 30).unwrap())
        .scoped(scope())
        .build()
        .unwrap();
    match &op.key {
        DVal::Map(m) => {
            assert_eq!(m.get(&fid("email")), Some(&DVal::String("a@x.com".into())));
        }
        other => panic!("expected key map, got {other:?}"),
    }
    match &op.value {
        DVal::Map(m) => {
            assert_eq!(m.get(&fid("name")), Some(&DVal::String("Alice".into())));
            assert_eq!(m.get(&fid("age")), Some(&DVal::Int(30)));
        }
        other => panic!("expected value map, got {other:?}"),
    }
}

// ============================================================================
// Delete
// ============================================================================

#[test]
fn delete_basic() {
    let op = delete("sessions")
        .where_(feq("expired", true))
        .build()
        .unwrap();
    assert_eq!(op.delete_from.table, "sessions");
    let shamir_query_types::filter::Filter::Eq { field, value } = &op.where_clause else {
        panic!("expected Eq filter");
    };
    assert_eq!(field, &FieldTarget::Source(path(&["expired"])));
    assert_eq!(value, &shamir_query_types::filter::FilterValue::Bool(true));
    wire_round_trip(&op);
}

#[test]
fn delete_with_repo() {
    let op = Delete::with_repo("hot", "sessions")
        .where_(feq("expired", true))
        .build()
        .unwrap();
    assert_eq!(op.delete_from.repo, "hot");
    assert_eq!(op.delete_from.table, "sessions");
}

#[test]
fn delete_complex_where() {
    let inactive = feq("status", "inactive");
    let last_seen = filter::lt(sc(), "last_seen", 1000_i64).expect("field resolved");
    let f = crate::filter::and(vec![inactive, last_seen]);
    let op = delete("users").where_(f).build().unwrap();
    assert_eq!(op.delete_from.table, "users");
    // The where clause is an And with two children.
    let shamir_query_types::filter::Filter::And { filters } = &op.where_clause else {
        panic!("expected And filter");
    };
    assert_eq!(filters.len(), 2);
    wire_round_trip(&op);
}

#[test]
fn delete_without_where_returns_err() {
    // build() now returns Err instead of panicking.
    let err = delete("users").build().unwrap_err();
    assert_eq!(err, BuilderError::MissingWhereClause);
}

#[test]
fn update_without_set_returns_err() {
    let err = update("users").build().unwrap_err();
    assert_eq!(err, BuilderError::MissingSetValue);
}

#[test]
fn update_set_null_still_builds() {
    // Regression for the representation fix: a deliberate Null field value
    // must build successfully — absence is tracked explicitly (`.set` never
    // called ⇒ `MissingSetValue`), so a real Null value is distinguishable
    // from "never called".
    let op = update("users")
        .set(
            doc()
                .set("flag", shamir_query_types::filter::FilterValue::Null)
                .unwrap(),
        )
        .scoped(scope())
        .build()
        .unwrap();
    match &op.set {
        DVal::Map(m) => assert_eq!(m.get(&fid("flag")), Some(&DVal::Null)),
        other => panic!("expected set map, got {other:?}"),
    }
}

#[test]
fn upsert_without_key_returns_err() {
    let err = upsert("cache")
        .value(doc().set("v", 1).unwrap())
        .build()
        .unwrap_err();
    assert_eq!(err, BuilderError::MissingKey);
}

#[test]
fn upsert_without_value_returns_err() {
    let err = upsert("cache").key_scalar("k").build().unwrap_err();
    assert_eq!(err, BuilderError::MissingValue);
}

#[test]
fn upsert_key_null_value_null_still_builds() {
    // Deliberate Null values on both sides — must build Ok (representation
    // fix: absence is tracked by never calling `.key`/`.value`, not by a
    // Null sentinel).
    let op = upsert("cache")
        .key(
            doc()
                .set("k", shamir_query_types::filter::FilterValue::Null)
                .unwrap(),
        )
        .value(
            doc()
                .set("v", shamir_query_types::filter::FilterValue::Null)
                .unwrap(),
        )
        .scoped(scope())
        .build()
        .unwrap();
    match (&op.key, &op.value) {
        (DVal::Map(k), DVal::Map(v)) => {
            assert_eq!(k.get(&fid("k")), Some(&DVal::Null));
            assert_eq!(v.get(&fid("v")), Some(&DVal::Null));
        }
        other => panic!("expected id-keyed maps, got {other:?}"),
    }
}

// ============================================================================
// Cross-query ref in a write value ($query)
// ============================================================================

#[test]
fn insert_with_query_ref_value() {
    let r = val::qref(
        0,
        sc(),
        [
            val::NavStepInput::Index(0),
            val::NavStepInput::Key("id".to_string()),
        ],
    )
    .expect("field resolved");
    let op = insert("orders")
        .row(doc().set("total", 100).unwrap().set("user_id", r).unwrap())
        .build(sc())
        .unwrap();
    match decode_row(&op, 0) {
        DVal::Map(m) => {
            assert_eq!(m.get(&fid("total")), Some(&DVal::Int(100)));
            match m.get(&fid("user_id")) {
                Some(DVal::Executable(shamir_query_types::filter::FilterValue::QueryRef {
                    reference,
                })) => {
                    use shamir_query_types::read::OpSlot;
                    assert_eq!(reference.op, OpSlot(0));
                    assert_eq!(
                        reference.steps,
                        vec![
                            shamir_query_types::read::NavStep::Index(0),
                            shamir_query_types::read::NavStep::Field(fid("id")),
                        ],
                    );
                }
                other => panic!("expected executable query ref, got {other:?}"),
            }
        }
        other => panic!("expected record map, got {other:?}"),
    }
    wire_round_trip(&op);
}

#[test]
fn upsert_with_computed_value() {
    let raw_name = val::col(sc(), "raw_name").expect("field resolved");
    let op = upsert("profiles")
        .key_scalar("user:1")
        .value(
            doc()
                .set("raw_name", "ALICE")
                .unwrap()
                .set("name", val::func("strings/lower", [raw_name]))
                .unwrap(),
        )
        .scoped(scope())
        .build()
        .unwrap();
    match &op.value {
        DVal::Map(m) => {
            assert_eq!(m.get(&fid("raw_name")), Some(&DVal::String("ALICE".into())));
            match m.get(&fid("name")) {
                Some(DVal::Executable(shamir_query_types::filter::FilterValue::FnCall {
                    call,
                })) => {
                    let shamir_query_types::filter::FnCall::Complex { name, .. } = call else {
                        panic!("expected complex fn call, got {call:?}");
                    };
                    assert_eq!(name, "strings/lower");
                }
                other => panic!("expected executable fn call, got {other:?}"),
            }
        }
        other => panic!("expected value map, got {other:?}"),
    }
}
