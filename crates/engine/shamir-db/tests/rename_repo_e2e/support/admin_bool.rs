//! Read a boolean member of an admin reply array. Admin/DDL success replies
//! arrive as `Result(DVal::Array)` with values in the reply payload's
//! declaration order; keys are dropped on the numeric wire.

use shamir_query_types::read::QueryRecord;
use shamir_query_types::write::DVal;

pub fn admin_get_bool(record: &QueryRecord, index: usize) -> Option<bool> {
    match record {
        QueryRecord::Result(DVal::Array(values), _) => match values.get(index) {
            Some(DVal::Bool(value)) => Some(*value),
            _ => None,
        },
        _ => None,
    }
}
