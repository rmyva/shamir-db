//! Shared resolver-first scope helper for the filtered-ANN test cases.

use std::rc::Rc;

use shamir_query_builder::write::field_dictionary::LocalFieldDictionary;
use shamir_query_types::read::FieldId;

use crate::table::TableManager;

/// Resolver-first scope over the fixture interner (lookup-only: a missing
/// spelling is a panic, never an implicit allocation).
pub(crate) async fn rows_scope(tbl: &TableManager, fields: &[&str]) -> Rc<LocalFieldDictionary> {
    let interner = tbl.interner().get().await.unwrap();
    let pairs: Vec<(&str, FieldId)> = fields
        .iter()
        .map(|name| {
            (
                *name,
                FieldId::new(
                    interner
                        .get_ind(name)
                        .unwrap_or_else(|| panic!("field {name:?} not interned for test query"))
                        .id(),
                )
                .expect("nonzero field id"),
            )
        })
        .collect();
    Rc::new(LocalFieldDictionary::from_pairs(pairs).unwrap())
}
