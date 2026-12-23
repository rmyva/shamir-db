//! Test-only field-dictionary scope support for the numeric field-ID wire.
//!
//! Tests that seed documents or build textual filters through the query
//! builder must lower every field spelling through the repo's published
//! dictionary AND stamp the batch with the repo's dictionary-incarnation
//! scope (`Batch::build` copies only the explicit `scopes(...)`; without the
//! `ScopeTable { repo, incarnation }` entry the engine refuses every write
//! with `unknown_repo_scope`). This module touches the repo interner (the
//! same registry the `InternerTouch` batch op drives in production) and
//! returns both halves together. Minting is legitimate here because a test
//! fixture registering its own schema fields is the in-process equivalent
//! of the server-side first registration.

use std::rc::Rc;

use shamir_query_builder::dict::{FieldResolver, LocalFieldDictionary};
use shamir_query_types::read::{FieldId, ScopeTable};

use crate::ShamirDb;

/// The dictionary resolver and the wire scope for one repo, built together:
/// every write built with `resolver` must run in a batch carrying `scope`,
/// otherwise the write admission refuses with `unknown_repo_scope`.
pub(crate) struct RepoScope {
    pub resolver: Rc<dyn FieldResolver>,
    pub scope: ScopeTable,
}

/// Touch `fields` in the `db`/`repo` interner and build the matching
/// resolver + `ScopeTable`. The scope's wire repo name is `repo` itself —
/// pass the same repo string the batch's ops reference. Panics on interner
/// or admission failure: a fixture that cannot register its own fields is a
/// broken fixture.
#[cfg(test)]
pub(crate) async fn field_scope(
    shamir: &ShamirDb,
    db_name: &str,
    repo: &str,
    fields: &[&str],
) -> RepoScope {
    let db = shamir
        .get_db(db_name)
        .unwrap_or_else(|| panic!("fixture db {db_name} not found"));
    let repo_instance = db
        .get_repo(repo)
        .unwrap_or_else(|| panic!("fixture repo {db_name}.{repo} not found"));
    let permit = repo_instance
        .write_domain()
        .admit()
        .await
        .unwrap_or_else(|e| panic!("fixture write admission: {e}"));
    let fence = repo_instance
        .dictionary_incarnation_admitted(&permit)
        .await
        .unwrap_or_else(|e| panic!("fixture dictionary fence: {e}"));
    let mgr = repo_instance
        .repo_interner()
        .await
        .unwrap_or_else(|e| panic!("fixture interner manager: {e}"));
    let interner = mgr
        .get()
        .await
        .unwrap_or_else(|e| panic!("fixture interner: {e}"));
    let mut dict = LocalFieldDictionary::new();
    for field in fields {
        let key = interner
            .touch_ind(field)
            .unwrap_or_else(|e| panic!("fixture interner touch {field:?}: {e}"))
            .into_key();
        let id = FieldId::new(key.id()).expect("fixture interner issued a zero id");
        dict.touch(field, id)
            .expect("fixture dictionary touch failed");
    }
    RepoScope {
        resolver: Rc::new(dict),
        scope: ScopeTable {
            repo: repo.to_string(),
            incarnation: fence.incarnation.to_vec(),
        },
    }
}

/// Identical contract to [`field_scope`] (resolver + `ScopeTable` for one
/// repo) but NON-MUTATING: each field is resolved through
/// `interner.get_ind(field)` and only a name ALREADY registered gets the real
/// `FieldId`; a name that is NOT yet registered gets a placeholder id
/// (`u64::MAX - ordinal`, distinct per name) in the returned
/// `LocalFieldDictionary`. Placeholders are legitimate ONLY for reads the
/// test expects to be REFUSED before row decoding (absent table /
/// quarantine): an unregistered placeholder id would otherwise surface as an
/// admission error or decode wrong. Like [`field_scope`], this still takes
/// the dictionary fence via `dictionary_incarnation_admitted` (no touch).
#[cfg(test)]
pub(crate) async fn field_scope_peek(
    shamir: &ShamirDb,
    db_name: &str,
    repo: &str,
    fields: &[&str],
) -> RepoScope {
    let db = shamir
        .get_db(db_name)
        .unwrap_or_else(|| panic!("fixture db {db_name} not found"));
    let repo_instance = db
        .get_repo(repo)
        .unwrap_or_else(|| panic!("fixture repo {db_name}.{repo} not found"));
    let permit = repo_instance
        .write_domain()
        .admit()
        .await
        .unwrap_or_else(|e| panic!("fixture write admission: {e}"));
    let fence = repo_instance
        .dictionary_incarnation_admitted(&permit)
        .await
        .unwrap_or_else(|e| panic!("fixture dictionary fence: {e}"));
    let mgr = repo_instance
        .repo_interner()
        .await
        .unwrap_or_else(|e| panic!("fixture interner manager: {e}"));
    let interner = mgr
        .get()
        .await
        .unwrap_or_else(|e| panic!("fixture interner: {e}"));
    let mut dict = LocalFieldDictionary::new();
    for (ordinal, field) in fields.iter().enumerate() {
        let id = match interner.get_ind(field) {
            Some(key) => FieldId::new(key.id()).expect("fixture interner issued a zero id"),
            // Placeholder for an unregistered name (see doc above): distinct
            // per name via the ordinal, never colliding with a real id.
            None => FieldId::new(u64::MAX - ordinal as u64)
                .expect("fixture placeholder id must be nonzero"),
        };
        dict.touch(field, id)
            .expect("fixture dictionary touch failed");
    }
    RepoScope {
        resolver: Rc::new(dict),
        scope: ScopeTable {
            repo: repo.to_string(),
            incarnation: fence.incarnation.to_vec(),
        },
    }
}

/// Numeric `Filter::Eq` lowered against a system-store interner handle, for
/// engine-side `table.read` calls in tests: the field-ID wire carries ids
/// only, so a test-side textual field goes through the very interner the
/// read context already holds. Call BEFORE the interner moves into the
/// `FilterContext`.
pub(crate) fn eq_filter(
    interner: &shamir_types::core::interner::Interner,
    field: &str,
    value: shamir_query_types::filter::FilterValue,
) -> shamir_query_types::filter::Filter {
    let key = interner
        .get_ind(field)
        .unwrap_or_else(|| panic!("field {field:?} not interned in the store dictionary"));
    let id = shamir_query_types::read::FieldId::new(key.id()).expect("nonzero field id");
    shamir_query_types::filter::Filter::Eq {
        field: shamir_query_types::read::FieldTarget::Source(
            shamir_query_types::read::IdPath::new(vec![id]).expect("nonempty path"),
        ),
        value,
    }
}

/// Lower one numeric wire row into the named `QueryValue` map the row
/// assertions read: read rows arrive as ID-keyed `Full` DVal maps keyed by
/// the fixture dictionary; other carriers keep their generic view. Only the
/// spellings in `names` are mapped (the fixture dictionary's fields).
pub(crate) fn served_row(
    rec: &shamir_query_types::read::QueryRecord,
    resolver: &dyn FieldResolver,
    names: &[&str],
) -> shamir_types::types::value::QueryValue {
    use shamir_query_types::write::DVal;

    if let shamir_query_types::read::QueryRecord::Full(DVal::Map(fields), _) = rec {
        let mut map = crate::types::common::new_map();
        for name in names {
            let Ok(id) = resolver.field(name) else {
                continue;
            };
            let Some(value) = fields.get(&id) else {
                continue;
            };
            map.insert(name.to_string(), dval_query_value(value));
        }
        return shamir_types::types::value::QueryValue::Map(map);
    }
    rec.as_value().into_owned()
}

/// Fixture-grade DVal → QueryValue lowering (test rows carry only scalars,
/// lists and maps).
fn dval_query_value(
    value: &shamir_query_types::write::DVal,
) -> shamir_types::types::value::QueryValue {
    use shamir_query_types::write::DVal;

    match value {
        DVal::Null => shamir_types::types::value::QueryValue::Null,
        DVal::Bool(b) => shamir_types::types::value::QueryValue::Bool(*b),
        DVal::Int(i) => shamir_types::types::value::QueryValue::Int(*i),
        DVal::Float(f) => shamir_types::types::value::QueryValue::F64(*f),
        DVal::Binary(b) => shamir_types::types::value::QueryValue::Bin(b.clone()),
        DVal::String(s) => shamir_types::types::value::QueryValue::Str(s.clone()),
        DVal::Array(a) => {
            shamir_types::types::value::QueryValue::List(a.iter().map(dval_query_value).collect())
        }
        DVal::Map(m) => {
            let mut map = crate::types::common::new_map();
            for (id, v) in m {
                map.insert(id.get().to_string(), dval_query_value(v));
            }
            shamir_types::types::value::QueryValue::Map(map)
        }
        // Fixture rows never carry executable operands, reflective keys or
        // unsigned values above i64::MAX.
        DVal::Uint(_) | DVal::Executable(_) | DVal::ReflectiveKey { .. } => {
            shamir_types::types::value::QueryValue::Null
        }
    }
}
