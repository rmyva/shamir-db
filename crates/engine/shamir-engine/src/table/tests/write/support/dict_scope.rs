//! Test-only builder-scope support for the write-path tests.
//!
//! Explicit touch + snapshot, mirroring the FK1 dictionary contract: spellings
//! are interned here (never inside a builder) and their ids are snapshotted
//! into an owned [`LocalFieldDictionary`] scope.

use shamir_query_builder::write::field_dictionary::{FieldResolver, LocalFieldDictionary};
use shamir_query_types::read::FieldId;
use shamir_types::core::interner::{InternerError, TouchInd};

use crate::table::TableManager;

/// Intern (`touch_ind`) one spelling on `tbl`'s interner and return its id.
/// Failures (e.g. an exhausted interner quota) surface to the caller.
pub(crate) async fn touch_id(tbl: &TableManager, name: &str) -> Result<u64, InternerError> {
    let interner = tbl.interner().get().await.unwrap();
    match interner.touch_ind(name)? {
        TouchInd::Exists(k) | TouchInd::New(k) => Ok(k.id()),
    }
}

/// Touch every spelling on `tbl`'s interner (registering unknown ones) and
/// snapshot the resulting ids into an owned builder scope.
///
/// NOTE: deliberately does NOT call `interner().persist()` — the fixture
/// must leave the touched ids above the persisted high-water mark so the
/// DML commit's WAL interner delta (and any durability assertions built on
/// it) is exercised. The builder consumes only the returned scope.
pub(crate) async fn dict_scope(
    tbl: &TableManager,
    names: &[&str],
) -> std::rc::Rc<dyn FieldResolver> {
    let mut pairs = Vec::with_capacity(names.len());
    for name in names {
        let id = touch_id(tbl, name).await.expect("fixture interner touch");
        pairs.push((*name, FieldId::new(id).expect("nonzero fixture field id")));
    }
    let dict = LocalFieldDictionary::from_pairs(pairs).expect("fixture dictionary pairs");
    std::rc::Rc::new(dict)
}
