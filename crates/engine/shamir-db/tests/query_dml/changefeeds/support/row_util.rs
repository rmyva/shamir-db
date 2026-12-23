//! Numeric reply-row accessors (field-id keyed reads) for the integration
//! tests that read `QueryRecord::Full` rows. A separate module so binaries
//! that only need `scope_util::field_scope` carry no unused helpers.

use shamir_query_builder::dict::FieldResolver;
use shamir_query_types::read::receipts::{BufferConfigReceipt, ListIndexesReceipt, TypedReplyDto};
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

/// Borrow a field from a numeric reply row. `Full` rows carry a `DVal` map
/// keyed by `FieldId`; `Result` rows carry a single non-map value with no
/// field to address.
pub fn row_field(record: &QueryRecord, field: FieldId) -> Option<&DVal> {
    match record {
        QueryRecord::Full(DVal::Map(map), _) => map.get(&field),
        _ => None,
    }
}

/// Read a string field from a numeric reply row by field id.
pub fn row_get_str(record: &QueryRecord, field: FieldId) -> Option<&str> {
    match row_field(record, field) {
        Some(DVal::String(value)) => Some(value.as_str()),
        _ => None,
    }
}

/// Read a signed integer field from a numeric reply row by field id.
pub fn row_get_i64(record: &QueryRecord, field: FieldId) -> Option<i64> {
    match row_field(record, field) {
        Some(DVal::Int(value)) => Some(*value),
        _ => None,
    }
}

/// Read an unsigned integer field from a numeric reply row by field id.
pub fn row_get_u64(record: &QueryRecord, field: FieldId) -> Option<u64> {
    match row_field(record, field) {
        Some(DVal::Int(value)) if *value >= 0 => Some(*value as u64),
        Some(DVal::Uint(value)) => Some(*value),
        _ => None,
    }
}

/// Read an unsigned integer member of an admin reply array.
pub fn admin_get_u64(record: &QueryRecord, index: usize) -> Option<u64> {
    match record {
        QueryRecord::Result(DVal::Array(values), _) => match values.get(index) {
            Some(DVal::Int(value)) if *value >= 0 => Some(*value as u64),
            Some(DVal::Uint(value)) => Some(*value),
            _ => None,
        },
        _ => None,
    }
}

/// Read a boolean member of an admin reply array.
pub fn admin_get_bool(record: &QueryRecord, index: usize) -> Option<bool> {
    match record {
        QueryRecord::Result(DVal::Array(values), _) => match values.get(index) {
            Some(DVal::Bool(value)) => Some(*value),
            _ => None,
        },
        _ => None,
    }
}

/// Read a string member of an admin reply array. Admin/DDL success replies
/// arrive as `Result(DVal::Array)` with values in the reply payload's
/// declaration order; keys are dropped on the numeric wire.
pub fn admin_get_str(record: &QueryRecord, index: usize) -> Option<&str> {
    match record {
        QueryRecord::Result(DVal::Array(values), _) => match values.get(index) {
            Some(DVal::String(value)) => Some(value.as_str()),
            _ => None,
        },
        _ => None,
    }
}

/// Read a string-list member of an admin reply array (declaration order).
pub fn admin_get_str_list(record: &QueryRecord, index: usize) -> Option<Vec<&str>> {
    match record {
        QueryRecord::Result(DVal::Array(values), _) => match values.get(index) {
            Some(DVal::Array(items)) => items
                .iter()
                .map(|item| match item {
                    DVal::String(value) => Some(value.as_str()),
                    _ => None,
                })
                .collect(),
            _ => None,
        },
        _ => None,
    }
}

/// Unwrap a typed `ListIndexesReceipt` reply (`LIST INDEXES`).
pub fn typed_list_indexes(record: &QueryRecord) -> Option<ListIndexesReceipt> {
    match record {
        QueryRecord::TypedReply(dto) => match &**dto {
            TypedReplyDto::ListIndexes(receipt) => Some(receipt.clone()),
            _ => None,
        },
        _ => None,
    }
}

/// Unwrap the typed `BufferConfigReceipt` reply (buffer GET/SET/ALTER,
/// reply id 20). The former map-valued refusal is gone: every buffer-config
/// op answers with its own typed record.
pub fn typed_buffer_config(record: &QueryRecord) -> Option<BufferConfigReceipt> {
    match record {
        QueryRecord::TypedReply(dto) => match &**dto {
            TypedReplyDto::BufferConfig(receipt) => Some(receipt.clone()),
            _ => None,
        },
        _ => None,
    }
}
