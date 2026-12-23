//! Scope field-ids and string reads for numeric reply rows, shared by the
//! integration tests that read field-id keyed data. Admin reply array
//! accessors live in sibling `support/admin_*.rs` modules so each binary
//! binds only the accessors it actually calls.

use shamir_query_builder::dict::FieldResolver;
use shamir_query_types::read::{FieldId, QueryRecord};
use shamir_query_types::write::DVal;

use crate::scope_util::RepoScope;

/// Field id of a spelling registered in the repo scope's dictionary. Panics
/// on an unregistered spelling: a fixture reading a field it never
/// registered is a broken fixture.
pub trait ScopeFieldIds {
    fn field_id(&self, field: &str) -> FieldId;
}

impl ScopeFieldIds for RepoScope {
    fn field_id(&self, field: &str) -> FieldId {
        self.resolver
            .field(field)
            .unwrap_or_else(|e| panic!("fixture scope has no field id for {field:?}: {e:?}"))
    }
}

/// Read a string field from a numeric reply row by field id. `Full` rows
/// carry a `DVal` map keyed by `FieldId`; `Result` rows carry a single
/// non-map value with no field to address.
pub fn row_get_str(record: &QueryRecord, field: FieldId) -> Option<&str> {
    match record {
        QueryRecord::Full(DVal::Map(map), _) => match map.get(&field) {
            Some(DVal::String(value)) => Some(value.as_str()),
            _ => None,
        },
        _ => None,
    }
}
