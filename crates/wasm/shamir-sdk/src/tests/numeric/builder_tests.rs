//! Regression tests for the builder→`Db::execute` seam
//! (RV-QUERY-BUILDER-63B52B5C): `Db::execute` must validate via
//! `Batch::try_build`, so deferred registration errors surface as `Err`
//! instead of being sent silently to the host.
//!
//! NOTE: the host-call half of `Db::execute` (`host_imports::db_execute`)
//! is guest-only (panics off-WASM), so these tests exercise the testable
//! seam — `batch_request`, the Batch→`BatchRequest` conversion helper that
//! `Db::execute` uses for its request construction. The full host round-trip
//! is covered by the WASM e2e suite. Note that this test therefore does NOT
//! catch a revert of `Db::execute`'s routing line alone (the guest-only host
//! call cannot run in a unit test); the routing is covered by CI e2e.

#![cfg(feature = "query-builder")]

use crate::api::db::{batch_request, with_execute_encoding_error};
use crate::{Db, ErrorKind};
use shamir_query_builder::batch::{Batch, BuildError};
use shamir_query_builder::dict::{FieldResolver, LocalFieldDictionary};
use shamir_query_builder::query::Query;
use shamir_query_builder::shamir_query_types::read::FieldId;
use std::rc::Rc;

fn local_dict() -> LocalFieldDictionary {
    LocalFieldDictionary::from_pairs([("n", FieldId::new(7).unwrap())]).unwrap()
}

fn scoped_query(table: &str) -> Query {
    Query::from(table)
        .with_scope(Rc::new(local_dict()))
        .where_gte("n", 2_i64)
}

#[test]
fn execute_owned_maps_validation_error_like_borrowed_without_host_call() {
    let mut batch = Batch::new();
    batch
        .try_query("dup", scoped_query("first"))
        .expect("first registration");
    batch
        .try_query("dup", scoped_query("second"))
        .expect("second registration");
    let borrowed = Db::new().execute(&batch).unwrap_err();
    let owned = Db::new().execute_owned(batch).unwrap_err();
    assert_eq!(borrowed.kind(), ErrorKind::User);
    assert_eq!(owned.kind(), borrowed.kind());
    assert_eq!(owned.message(), borrowed.message());
    assert!(owned.message().starts_with("execute: invalid batch: "));
    assert!(owned.message().contains("already registered"));
}

#[test]
fn rv_sdk_6d2497ca_execute_maps_production_encoding_failure_to_codec() {
    let mut batch = Batch::new();
    batch.id(7);
    batch
        .try_query("rows", scoped_query("items"))
        .expect("query registration");
    with_execute_encoding_error(|| {
        let error = Db::new().execute(&batch).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Codec);
        assert!(error.message().contains("execute: encode batch"));
    });
}

#[test]
fn rv_query_builder_63b52b5c_sdk_execute_surfaces_duplicate_alias() {
    let mut b = Batch::new();
    b.try_query("dup", scoped_query("first_table"))
        .expect("first registration");
    b.try_query("dup", scoped_query("second_table"))
        .expect("second registration");

    let err = batch_request(&b).unwrap_err();
    assert!(
        err.message().contains("already registered"),
        "expected DuplicateAlias surfaced through the execute seam, got: {}",
        err.message()
    );
    // And the exact typed error is a DuplicateAlias (check via try_build).
    assert!(matches!(
        b.try_build().unwrap_err(),
        BuildError::DuplicateAlias { .. }
    ));
}

#[test]
fn try_query_refuses_a_spelling_outside_the_local_dictionary() {
    let mut b = Batch::new();
    b.id(0);
    let error = b
        .try_query(
            "rows",
            Query::from("items")
                .with_scope(Rc::new(LocalFieldDictionary::new()))
                .where_gte("missing", 1_i64),
        )
        .expect_err("unknown field must be refused");
    let dict = local_dict();
    assert!(matches!(
        error,
        shamir_query_builder::query::QueryBuildError::Dictionary(
            shamir_query_builder::dict::DictError::UnknownField(_)
        )
    ));
    // The local dictionary itself resolves its own spelling fail-closed.
    assert_eq!(
        FieldResolver::field(&dict, "n").expect("known spelling"),
        FieldId::new(7).unwrap()
    );
    assert!(FieldResolver::field(&dict, "missing").is_err());
}
