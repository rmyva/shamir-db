//! Tests for `QueryEntry.when` conditional execution + cascade skip
//! (Epic03/B, #645). See `docs/dev-artifacts/design/oql-03-conditional-execution-adr.md`.
//!
//! `Batch`'s fluent `when` guard (numeric `QueryRef`/`OpSlot` form) is used
//! to attach guards to registered ops; response results are keyed by
//! numeric `OpSlot`.
//!
//! FK1 numeric form: filter fields travel as `FieldTarget::Source(IdPath)`
//! over `FieldId`s and `$query` refs as `OpSlot` + `NavStep`s — never as
//! alias/path strings. Field spellings are lowered through an
//! interner-backed `LocalFieldDictionary` scope.

use std::rc::Rc;

use shamir_query_builder::batch::Batch;
use shamir_query_builder::dict::FieldResolver;
use shamir_query_builder::query::Query;
use shamir_query_builder::val::{qref_steps, NavStepInput};
use shamir_query_builder::write::{self, doc, LocalFieldDictionary};
use shamir_query_types::filter::{Filter, FilterValue, FnCall, ValueCompareOp};
use shamir_query_types::read::{FieldId, FieldTarget, IdPath, NavStep, OpSlot};
use shamir_types::access::Actor;

use crate::db_instance::db_instance::DbInstance;

use crate::query::batch::execute_batch_unchecked as execute_batch;

use super::super::common::{
    setup_resolver, setup_resolver_with_scalars, TestResolver, TxTestResolver,
};

/// Interner-backed dictionary for the `users` table: reads the real
/// `FieldId`s the engine's interner assigned to the seeded record fields
/// (`touch_ind` is idempotent, so touching only registers spellings the
/// seed inserts already interned) and publishes them as a
/// `LocalFieldDictionary` scope. The guard-only spellings (`anything`,
/// `never`, `never_present`, `never_either`) are never present on any
/// stored record — they are registered purely so the `when`-guard
/// `FieldTarget`s can carry a valid numeric `FieldId` while still never
/// matching the empty synthetic record.
async fn users_scope(db: &DbInstance) -> Rc<dyn FieldResolver> {
    let table = db.get_table("default", "users").await.unwrap();
    let interner = table.interner().get().await.unwrap();
    let mut dict = LocalFieldDictionary::new();
    for name in [
        "name",
        "status",
        "balance",
        "anything",
        "never",
        "never_present",
        "never_either",
    ] {
        interner.touch_ind(name).expect("interner touch succeeds");
        let id = interner.get_ind(name).expect("field was interned").id();
        dict.touch(name, FieldId::new(id).expect("interner ids are nonzero"))
            .expect("valid field id");
    }
    Rc::new(dict)
}

/// `FieldTarget::Source(IdPath([id(field)]))` for a spelling registered in
/// the fixture scope — the numeric replacement for the legacy textual
/// `field: vec!["...".to_string()]` literals.
fn target(scope: &dyn FieldResolver, field: &str) -> FieldTarget {
    let id = scope
        .field(field)
        .expect("spelling registered in fixture scope");
    FieldTarget::Source(IdPath::new(vec![id]).expect("single-segment path"))
}

#[path = "overflow/when_skip_execution_tests.rs"]
mod when_skip_execution_tests;
#[path = "overflow/when_skip_plan_and_scalars_tests.rs"]
mod when_skip_plan_and_scalars_tests;
