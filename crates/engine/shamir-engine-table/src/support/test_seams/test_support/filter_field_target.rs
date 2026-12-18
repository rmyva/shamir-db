//! Filter-field helpers for tests: spell a dotted field name into a
//! typed `FieldTarget` through the repo interner (lookup only — never
//! interns, never falls back to names on the wire).

use shamir_query_types::read::{FieldId, FieldTarget, IdPath};
use shamir_types::core::interner::Interner;

/// Resolve a dotted field spelling to `FieldTarget::Source` via the
/// repo dictionary. Panics in tests when a segment is unregistered —
/// callers intern their fields before building queries.
pub fn field_target(interner: &Interner, dotted: &str) -> FieldTarget {
    FieldTarget::Source(id_path(interner, dotted))
}

/// Resolve a dotted field spelling to an `IdPath` via the repo dictionary.
pub fn id_path(interner: &Interner, dotted: &str) -> IdPath {
    let segments: Vec<FieldId> = dotted
        .split('.')
        .map(|name| {
            interner
                .get_ind(name)
                .and_then(|key| FieldId::new(key.id()))
                .unwrap_or_else(|| panic!("field {name:?} not interned for test query"))
        })
        .collect();
    IdPath::new(segments).expect("nonempty field path")
}
