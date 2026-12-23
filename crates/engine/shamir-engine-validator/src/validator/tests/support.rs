//! Shared numeric-lane test helpers: dictionary-backed field ids and paths.
//!
//! Tests construct rules/records through the repo interner exactly as the
//! production adapters do — ids are published via `touch_ind_unmetered` and
//! resolved through `get_ind`; no id numbers are invented.

use shamir_query_types::read::{FieldId, IdPath};
use shamir_types::core::interner::Interner;

/// Intern `names` in order and return the interner plus the published
/// [`FieldId`]s (index-aligned with `names`).
pub fn interner_with(names: &[&str]) -> (Interner, Vec<FieldId>) {
    let interner = Interner::new();
    let mut ids = Vec::with_capacity(names.len());
    for name in names {
        let key = interner
            .touch_ind_unmetered(name)
            .expect("test name must intern");
        ids.push(FieldId::new(key.into_key().id()).expect("interned ids are nonzero"));
    }
    (interner, ids)
}

/// Build a nonempty [`IdPath`] from segments (test convenience).
pub fn path(segments: &[FieldId]) -> IdPath {
    IdPath::new(segments.to_vec()).expect("test path is nonempty")
}

/// Alias of [`path`] that does not collide with local `path` parameters
/// in test helpers.
pub fn id_path(segments: &[FieldId]) -> IdPath {
    path(segments)
}

/// The name → id resolver handed to `decode_validation_result`.
pub fn resolver_of(interner: &Interner) -> impl Fn(&str) -> Option<FieldId> + '_ {
    move |name: &str| interner.get_ind(name).and_then(|k| FieldId::new(k.id()))
}

/// Process-wide fixture dictionary for rule tests: names resolve lazily to
/// their published ids; ids are never invented.
pub fn lazy_dict() -> &'static Interner {
    static DICT: std::sync::LazyLock<Interner> = std::sync::LazyLock::new(Interner::new);
    &DICT
}

/// Resolve one fixture name to its published [`FieldId`].
pub fn fid(name: &str) -> FieldId {
    let key = lazy_dict()
        .touch_ind_unmetered(name)
        .expect("fixture name interns");
    FieldId::new(key.into_key().id()).expect("interned ids are nonzero")
}

/// Numeric path from fixture name segments.
pub fn fid_path(segments: &[&str]) -> IdPath {
    let ids: Vec<FieldId> = segments.iter().map(|s| fid(s)).collect();
    IdPath::new(ids).expect("fixture path is nonempty")
}
