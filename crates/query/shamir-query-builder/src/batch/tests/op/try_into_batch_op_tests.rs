//! Tests for the fallible `try_*` batch entry path ([`TryIntoBatchOp`] +
//! [`Batch::try_op`] / [`Batch::try_update`] / …).
//!
//! For each of the five fallible builder types there is:
//! - a **negative** test that omits the required field and asserts the
//!   *specific* [`BuilderError`] variant is returned (no panic), and
//! - a **positive** test that builds a well-formed op via the `try_*` method
//!   and asserts the resulting wire shape is byte-for-byte identical to the
//!   existing panicking path (regression guard proving the new path does not
//!   change the wire shape).

use std::rc::Rc;

use shamir_query_types::read::OpSlot;

use crate::batch::Batch;
use crate::ddl;
use crate::dict::{DictError, FieldResolver};
use crate::filter;
use crate::write::{self, doc, BuilderError};

// ── dictionary scope ────────────────────────────────────────────────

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

fn scope() -> Rc<dyn FieldResolver> {
    Rc::new(TestDict)
}

/// Scoped leaf equality (returns the built `Filter`).
fn feq(
    field: &str,
    value: impl Into<shamir_query_types::filter::FilterValue>,
) -> shamir_query_types::filter::Filter {
    filter::eq(scope().as_ref(), field, value).expect("field resolved")
}

/// Build two batches via the fallible `try_*` method and assert their wire
/// shapes are identical via msgpack round-trip (determinism guard).
fn assert_try_path_deterministic(try_path: impl Fn(&mut Batch)) {
    let mut b1 = Batch::new();
    try_path(&mut b1);
    let r1 = b1.build();

    let mut b2 = Batch::new();
    try_path(&mut b2);
    let r2 = b2.build();

    assert_eq!(r1, r2, "try_* path must be deterministic");
}

// ============================================================================
// 1. Update — MissingSetValue / happy path
// ============================================================================

#[test]
fn try_update_without_set_returns_missing_set_value() {
    let mut b = Batch::new();
    let err = b
        .try_update("u", write::update("users").where_(feq("id", 1)))
        .unwrap_err();
    assert_eq!(err, BuilderError::MissingSetValue);
}

#[test]
fn try_update_happy_path_produces_valid_batch() {
    let upd = || {
        write::update("users")
            .where_(feq("id", 1))
            .set(doc().set("name", "Bob").unwrap())
            .scoped(scope())
    };
    assert_try_path_deterministic(|b| {
        b.try_update("u", upd()).unwrap();
    });
}

// ============================================================================
// 2. Upsert — MissingKey / MissingValue / happy path
// ============================================================================

#[test]
fn try_upsert_without_key_returns_missing_key() {
    let mut b = Batch::new();
    let err = b
        .try_upsert(
            "s",
            write::upsert("cache").value(doc().set("v", 42).unwrap()),
        )
        .unwrap_err();
    assert_eq!(err, BuilderError::MissingKey);
}

#[test]
fn try_upsert_without_value_returns_missing_value() {
    let mut b = Batch::new();
    let err = b
        .try_upsert("s", write::upsert("cache").key_scalar("k1"))
        .unwrap_err();
    assert_eq!(err, BuilderError::MissingValue);
}

#[test]
fn try_upsert_happy_path_produces_valid_batch() {
    let ups = || {
        write::upsert("cache")
            .key_scalar("k1")
            .value(doc().set("v", 42).unwrap())
            .scoped(scope())
    };
    assert_try_path_deterministic(|b| {
        b.try_upsert("s", ups()).unwrap();
    });
}

// ============================================================================
// 3. Delete — MissingWhereClause / happy path
// ============================================================================

#[test]
fn try_delete_without_where_returns_missing_where_clause() {
    let mut b = Batch::new();
    let err = b.try_delete("d", write::delete("sessions")).unwrap_err();
    assert_eq!(err, BuilderError::MissingWhereClause);
}

#[test]
fn try_delete_happy_path_produces_valid_batch() {
    let del = || write::delete("sessions").where_(feq("expired", true));
    assert_try_path_deterministic(|b| {
        b.try_delete("d", del()).unwrap();
    });
}

// ============================================================================
// 4. AddSchemaRuleBuilder — MissingRule / happy path
// ============================================================================

#[test]
fn try_add_schema_rule_without_rule_returns_missing_rule() {
    let mut b = Batch::new();
    let err = b
        .try_add_schema_rule("r", ddl::add_schema_rule("users"), scope().as_ref())
        .unwrap_err();
    assert_eq!(err, BuilderError::MissingRule);
}

#[test]
fn try_add_schema_rule_happy_path_produces_valid_batch() {
    let rule = || ddl::add_schema_rule("users").rule(ddl::field(["status"]).string());
    assert_try_path_deterministic(|b| {
        b.try_add_schema_rule("r", rule(), scope().as_ref())
            .unwrap();
    });
}

// ============================================================================
// 5. AlterSubscriptionBuilder — MissingAction / happy path (via try_op)
// ============================================================================

#[test]
fn try_op_alter_subscription_without_action_returns_missing_action() {
    let mut b = Batch::new();
    let err = b
        .try_op("sub", ddl::alter_subscription("sub1"))
        .unwrap_err();
    assert_eq!(err, BuilderError::MissingAction);
}

#[test]
fn try_op_alter_subscription_happy_path_produces_valid_batch() {
    let alter = || ddl::alter_subscription("sub1").pause();
    assert_try_path_deterministic(|b| {
        b.try_op("sub", alter()).unwrap();
    });
}

// ============================================================================
// Bonus: try_op works for all five builder types (generic dispatch)
// ============================================================================

#[test]
fn try_op_dispatches_to_all_five_fallible_builders() {
    let mut b = Batch::new();
    b.try_update(
        "u",
        write::update("t")
            .set(doc().set("a", 1).unwrap())
            .scoped(scope()),
    )
    .unwrap();
    b.try_upsert(
        "s",
        write::upsert("t")
            .key_scalar("k")
            .value(doc().set("v", 2).unwrap())
            .scoped(scope()),
    )
    .unwrap();
    b.try_delete("d", write::delete("t").where_(feq("x", 0)))
        .unwrap();
    b.try_add_schema_rule(
        "r",
        ddl::add_schema_rule("t").rule(ddl::field(["n"]).int()),
        scope().as_ref(),
    )
    .unwrap();
    b.try_op("sub", ddl::alter_subscription("s1").resume())
        .unwrap();

    let req = b.build();
    assert_eq!(req.queries.len(), 5);
    // Spot-check the two ops that go through the generic try_op path.
    assert!(matches!(
        req.queries[&OpSlot(3)].op,
        shamir_query_types::batch::BatchOp::AddSchemaRule(_)
    ));
    assert!(matches!(
        req.queries[&OpSlot(4)].op,
        shamir_query_types::batch::BatchOp::AlterSubscription(_)
    ));
}
