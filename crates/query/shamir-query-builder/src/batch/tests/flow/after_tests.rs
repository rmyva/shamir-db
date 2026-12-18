//! Tests for the `Batch::after` explicit ordering API (FK1: `after` travels
//! as numeric `OpSlot` lists on each `QueryEntry`; aliases are
//! presentation-only).

use std::rc::Rc;

use crate::write::Doc;
use shamir_query_types::batch::QueryEntry;
use shamir_query_types::read::{FieldId, OpSlot};
use shamir_query_types::write::DVal;

use crate::batch::{Batch, BuildError, Handle};
use crate::ddl;
use crate::dict::{DictError, FieldResolver};
use crate::query::Query;
use crate::write::{self, doc};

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

fn scope() -> Rc<dyn FieldResolver> {
    Rc::new(TestDict)
}

fn q(table: &str) -> Query {
    Query::from(table).with_scope(scope())
}

fn alice_row() -> Doc {
    doc().set("name", "Alice").unwrap()
}

/// Fetch an entry by presentation alias via its declaration slot.
fn entry<'a>(req: &'a shamir_query_types::batch::BatchRequest, h: &Handle) -> &'a QueryEntry {
    req.queries.get(&OpSlot(h.slot())).expect("entry by slot")
}

#[test]
fn after_sets_field_on_dependent_entry() {
    let mut b = Batch::new();
    let mk = b.create_table("mk_tbl", ddl::create_table("users").repo("main"));
    let rows = b.insert(
        "rows",
        write::insert("users")
            .row(alice_row())
            .build(scope().as_ref())
            .unwrap(),
    );
    b.after(&rows, &mk);

    let req = b.build();
    assert_eq!(entry(&req, &rows).after, vec![OpSlot(mk.slot())]);
    assert!(entry(&req, &mk).after.is_empty());
}

#[test]
fn after_wire_contains_after_for_dependent_only() {
    let mut b = Batch::new();
    b.id(1);
    let mk = b.create_table("mk_tbl", ddl::create_table("users").repo("main"));
    let rows = b.insert(
        "rows",
        write::insert("users")
            .row(alice_row())
            .build(scope().as_ref())
            .unwrap(),
    );
    b.after(&rows, &mk);

    let req = b.build();

    // Typed view: only the dependent entry carries the ordering edge.
    assert_eq!(entry(&req, &rows).after, vec![OpSlot(mk.slot())]);
    assert!(entry(&req, &mk).after.is_empty());

    // Wire view: the request still encodes, and the wire `after` list on the
    // dependent entry carries exactly one numeric op slot.
    let bytes = crate::wire::ToWire::to_msgpack(&req).expect("wire encode");

    // Round-trip through the wire codec preserves the typed edges.
    let back: shamir_query_types::batch::BatchRequest =
        shamir_query_types::wire::codec::wire_decode(&bytes).expect("wire decode");
    assert_eq!(
        back.queries.get(&OpSlot(rows.slot())).expect("rows").after,
        vec![OpSlot(mk.slot())]
    );
    assert!(back
        .queries
        .get(&OpSlot(mk.slot()))
        .expect("mk")
        .after
        .is_empty());
}

#[test]
fn try_build_catches_unknown_after_target() {
    let mut b = Batch::new();
    let mk = b.create_table("mk_tbl", ddl::create_table("users").repo("main"));
    // Register an `after` edge pointing at a handle whose alias is not
    // registered in this batch (mirrors the old raw-push scenario through
    // the typed API: unknown ordering targets are deferred errors).
    let ghost = Handle {
        alias: "nonexistent".into(),
        slot: 99,
    };
    b.after(&mk, &ghost);

    let err = b.try_build().unwrap_err();
    assert!(
        matches!(
            &err,
            BuildError::UnknownOrderingTarget {
                alias,
                operation: "after",
            } if alias == "nonexistent"
        ),
        "expected UnknownOrderingTarget, got: {err:?}"
    );
}

#[test]
fn try_build_catches_self_after() {
    let mut b = Batch::new();
    let mk = b.create_table("mk_tbl", ddl::create_table("users").repo("main"));
    b.after(&mk, &mk);

    let err = b.try_build().unwrap_err();
    assert!(
        matches!(&err, BuildError::SelfReference { alias } if alias == "mk_tbl"),
        "expected SelfReference, got: {err:?}"
    );
}

#[test]
fn try_build_catches_after_path_tail() {
    // `after` is alias-only ordering; there is no fluent path-tail input
    // anymore. The typed analogue of the old "mk_tbl[0].id" garbage is an
    // `after` edge to a valid handle (ordering only), while the DATA
    // dependency (`mk[0].id`) must travel as a `$query` ref instead. Guard
    // the contract: a well-formed `after` edge carries no path tail and
    // validates cleanly.
    let mut b = Batch::new();
    let mk = b.create_table("mk_tbl", ddl::create_table("users").repo("main"));
    let rows = b.insert(
        "rows",
        write::insert("users")
            .row(alice_row())
            .build(scope().as_ref())
            .unwrap(),
    );
    b.after(&rows, &mk);

    let req = b.try_build().expect("alias-only after must validate");
    assert_eq!(entry(&req, &rows).after, vec![OpSlot(mk.slot())]);
}

#[test]
fn query_after_registers_dependency_equivalent_to_post_hoc_after() {
    let mut b = Batch::new();
    let mk = b.create_table("mk_tbl", ddl::create_table("users").repo("main"));
    let rows = b.try_query_after("rows", q("users"), &[&mk]).unwrap();

    let req = b.build();
    assert_eq!(entry(&req, &rows).after, vec![OpSlot(mk.slot())]);
}

#[test]
fn insert_after_registers_dependency_equivalent_to_post_hoc_after() {
    let mut b = Batch::new();
    let mk = b.create_table("mk_tbl", ddl::create_table("users").repo("main"));
    let rows = b.insert_after(
        "rows",
        write::insert("users")
            .row(alice_row())
            .build(scope().as_ref())
            .unwrap(),
        &[&mk],
    );

    let via_fluent = entry(&b.build(), &rows).after.clone();

    // Build an equivalent batch using the post-hoc `after()` and compare.
    let mut b2 = Batch::new();
    let mk2 = b2.create_table("mk_tbl", ddl::create_table("users").repo("main"));
    let rows2 = b2.insert(
        "rows",
        write::insert("users")
            .row(alice_row())
            .build(scope().as_ref())
            .unwrap(),
    );
    b2.after(&rows2, &mk2);
    let via_post_hoc = entry(&b2.build(), &rows2).after.clone();

    assert_eq!(via_fluent, via_post_hoc);
    assert_eq!(via_fluent, vec![OpSlot(mk2.slot())]);
}

// -------------------------------------------------------------------------
// Naming collision regression guard (task #630 — Epic01/C gap #7)
// -------------------------------------------------------------------------
//
// `Query::after` (keyset/seek pagination cursor, on `crate::query::Query`)
// and `Batch::after` (dependency ordering, on `crate::batch::Batch`) share a
// name but live on unrelated types with unrelated signatures. This test
// exercises BOTH `after` methods in the same file/scope, on both types, to
// pin that today they coexist without a single compile-time or run-time
// conflict.
#[test]
fn query_after_and_batch_after_coexist_without_naming_conflict() {
    // `Query::after` — keyset pagination cursor (FK1 row 10: literal `DVal`
    // seek tuple).
    let read_query = q("users")
        .order_by_asc("score")
        .after(vec![DVal::Int(30)], Some(2))
        .build()
        .unwrap();
    assert!(
        matches!(
            read_query.pagination,
            shamir_query_types::read::Pagination::After { .. }
        ),
        "Query::after must build keyset pagination, got {:?}",
        read_query.pagination
    );

    // `Batch::after` — explicit dependency ordering.
    let mut b = Batch::new();
    let mk = b.create_table("mk_tbl", ddl::create_table("users").repo("main"));
    let rows = b.insert(
        "rows",
        write::insert("users")
            .row(alice_row())
            .build(scope().as_ref())
            .unwrap(),
    );
    b.after(&rows, &mk);
    let req = b.build();
    assert_eq!(
        entry(&req, &rows).after,
        vec![OpSlot(mk.slot())],
        "Batch::after must register dependency ordering, unaffected by \
         Query::after existing in the same scope"
    );
}
