//! Regression tests for deferred registration errors:
//! - duplicate alias registration keeps the FIRST op and errors on `try_build`
//! - `after`/`when` with an unregistered alias errors on `try_build`
//!   (no silent no-op).

use shamir_query_types::batch::BatchOp;
use shamir_query_types::read::OpSlot;

use std::rc::Rc;

use crate::batch::{Batch, BuildError, Handle};
use crate::dict::{DictError, FieldResolver};
use crate::filter;
use crate::query::Query;
use crate::write::{self, doc};

#[derive(Debug, Clone, Copy, Default)]
struct TestDict;

impl FieldResolver for TestDict {
    fn field(&self, name: &str) -> Result<shamir_query_types::read::FieldId, DictError> {
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for byte in name.bytes() {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        Ok(shamir_query_types::read::FieldId::new(hash).unwrap())
    }
}

fn scope() -> Rc<dyn FieldResolver> {
    Rc::new(TestDict)
}

fn id_of(name: &str) -> shamir_query_types::read::FieldId {
    scope().field(name).expect("field resolved")
}

// keep id_of exercised
#[test]
fn dictionary_ids_are_stable() {
    assert_eq!(id_of("a"), id_of("a"));
}

fn feq(
    field: &str,
    value: impl Into<shamir_query_types::filter::FilterValue>,
) -> shamir_query_types::filter::Filter {
    filter::eq(scope().as_ref(), field, value).expect("field resolved")
}

#[test]
fn owned_request_preserves_deferred_error_precedence() {
    let mut batch = Batch::new();
    batch
        .try_query(
            "dup",
            Query::from("t")
                .with_scope(scope())
                .where_eq("id", crate::val::qref_all(9)),
        )
        .unwrap();
    batch.try_query("dup", Query::from("other")).unwrap();
    let borrowed = batch.try_build().unwrap_err();
    assert!(matches!(&borrowed, BuildError::DuplicateAlias { alias } if alias == "dup"));
    assert_eq!(batch.try_into_request().unwrap_err(), borrowed);
}

#[test]
fn rv_query_builder_63b52b5c_duplicate_alias_keeps_first_op_and_errors() {
    let mut b = Batch::new();
    b.try_query("dup", Query::from("first_table")).unwrap();
    b.insert(
        "dup",
        write::insert("second_table")
            .row(doc().set("a", 1).unwrap())
            .build(scope().as_ref())
            .unwrap(),
    );

    // try_build must error on the duplicate alias.
    let err = b.try_build().unwrap_err();
    assert!(
        matches!(&err, BuildError::DuplicateAlias { alias } if alias == "dup"),
        "expected DuplicateAlias, got {err:?}"
    );

    // The FIRST operation must survive: still a Read of first_table.
    let req = b.build();
    let entry = req.queries.get(&OpSlot(0)).expect("first entry kept");
    assert!(
        matches!(entry.op, BatchOp::Read(_)),
        "first op must not be replaced by the later registration, got {:?}",
        entry.op
    );
}

#[test]
fn rv_query_builder_2fd16c76_after_and_when_unknown_alias_error_in_try_build() {
    let mut b = Batch::new();
    let h = b.try_query("known", Query::from("t")).unwrap();
    let ghost = Handle {
        alias: "ghost".into(),
        slot: 99,
    };

    b.after(&h, &ghost);
    b.when(&ghost, feq("x", 1));

    // First deferred error is the `after` miss; the `when` miss must also be
    // recorded (an unfixed `after` alone would leave try_build succeeding).
    let err = b.try_build().unwrap_err();
    assert!(
        matches!(
            &err,
            BuildError::UnknownOrderingTarget {
                alias,
                operation: "after",
            } if alias == "ghost"
        ),
        "expected UnknownOrderingTarget after/ghost, got {err:?}"
    );

    // The `when` miss is recorded too.
    assert_eq!(b.deferred_errors.len(), 2);
    assert!(matches!(
        &b.deferred_errors[1],
        BuildError::UnknownOrderingTarget {
            alias,
            operation: "when",
        } if alias == "ghost"
    ));
}

// rv_query_builder_63b52b5c_to_msgpack_surfaces_duplicate_alias
#[test]
fn rv_query_builder_63b52b5c_to_msgpack_surfaces_duplicate_alias() {
    // `to_msgpack` is a production wire path — it must route through
    // `try_build` so the deferred duplicate-alias error surfaces as `Err`
    // instead of encoding a silently-truncated request.
    let mut b = Batch::new();
    b.try_query("dup", Query::from("first_table")).unwrap();
    b.insert(
        "dup",
        write::insert("second_table")
            .row(doc().set("a", 1).unwrap())
            .build(scope().as_ref())
            .unwrap(),
    );

    let err = b.to_msgpack().unwrap_err();
    assert!(
        matches!(&err, BuildError::DuplicateAlias { alias } if alias == "dup"),
        "expected DuplicateAlias from to_msgpack, got {err:?}"
    );
}

// rv_query_builder_2fd16c76_to_msgpack_surfaces_unknown_handle
#[test]
fn rv_query_builder_2fd16c76_to_msgpack_surfaces_unknown_handle() {
    // A deferred `after` miss (unknown handle) must also fail the wire path.
    let mut b = Batch::new();
    let h = b.try_query("known", Query::from("t")).unwrap();
    let ghost = Handle {
        alias: "ghost".into(),
        slot: 99,
    };
    b.after(&h, &ghost);

    let err = b.to_msgpack().unwrap_err();
    assert!(
        matches!(
            &err,
            BuildError::UnknownOrderingTarget {
                alias,
                operation: "after",
            } if alias == "ghost"
        ),
        "expected UnknownOrderingTarget from to_msgpack, got {err:?}"
    );
}

#[test]
fn return_only_of_an_unregistered_alias_errors() {
    let mut b = Batch::new();
    b.try_query("rows", Query::from("t")).unwrap();
    b.return_only(["rows", "typo"]);
    let err = b.try_build().unwrap_err();
    assert!(matches!(&err, BuildError::UnknownAlias { alias, .. } if alias == "typo"));
}

#[test]
fn non_finite_floats_are_refused_in_writes_and_filters() {
    for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert!(matches!(
            doc().set("a", bad).unwrap().build(scope().as_ref()),
            Err(write::BuilderError::NonFiniteFloat)
        ));
        assert!(matches!(
            Query::from("t")
                .with_scope(scope())
                .where_eq("a", bad)
                .build(),
            Err(crate::query::QueryBuildError::NonFiniteFloat)
        ));
        assert!(matches!(
            write::delete("t").where_(feq("a", bad)).build(),
            Err(write::BuilderError::NonFiniteFloat)
        ));

        let mut batch = Batch::new();
        let handle = batch.try_query("guarded", Query::from("t")).unwrap();
        batch.when(&handle, feq("a", bad));
        assert!(matches!(
            batch.try_build(),
            Err(BuildError::NonFiniteFloat { alias }) if alias == "guarded"
        ));
    }
}

#[test]
fn non_finite_call_parameters_are_refused() {
    let mut direct = Batch::new();
    direct.call("direct", "f", [f64::NAN]);
    let mut delivered = Batch::new();
    delivered.subscribe(
        "delivered",
        crate::batch::subscribe::Subscribe::table("t")
            .deliver_call(shamir_query_types::call::CallOp::new("f", [f64::INFINITY]))
            .build(),
    );
    for (batch, name) in [(direct, "direct"), (delivered, "delivered")] {
        assert!(matches!(
            batch.try_build(),
            Err(BuildError::NonFiniteFloat { alias }) if alias == name
        ));
    }
}
