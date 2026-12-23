//! Field borrow and non-string scalar reads for numeric reply rows
//! (`QueryRecord::Full`, `DVal` map keyed by `FieldId`). String reads live
//! in the parent `row_util.rs`; admin reply array accessors live in the
//! sibling `admin_*.rs` modules.

use shamir_query_types::read::{FieldId, QueryRecord};
use shamir_query_types::write::DVal;

/// Borrow a field from a numeric reply row. `Full` rows carry a `DVal` map
/// keyed by `FieldId`; `Result` rows carry a single non-map value with no
/// field to address.
pub fn row_field(record: &QueryRecord, field: FieldId) -> Option<&DVal> {
    match record {
        QueryRecord::Full(DVal::Map(map), _) => map.get(&field),
        _ => None,
    }
}

/// Read an integer field from a numeric reply row by field id.
pub fn row_get_i64(record: &QueryRecord, field: FieldId) -> Option<i64> {
    match row_field(record, field) {
        Some(DVal::Int(value)) => Some(*value),
        _ => None,
    }
}

/// Read a boolean field from a numeric reply row by field id.
pub fn row_get_bool(record: &QueryRecord, field: FieldId) -> Option<bool> {
    match row_field(record, field) {
        Some(DVal::Bool(value)) => Some(*value),
        _ => None,
    }
}
