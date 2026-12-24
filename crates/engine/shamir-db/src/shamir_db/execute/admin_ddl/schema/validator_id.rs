//! The persisted `schema_validator_id` of a table's catalogue record.

use super::admission::err_code;
use crate::query::batch::BatchError;
use crate::shamir_db::shamir_db::schema_management::SCHEMA_VALIDATOR_ID_FIELD;
use crate::types::value::QueryValue;
use shamir_types::types::record_id::RecordId;

/// The id in `rec`, or a new one if the table never had a schema. A value that
/// does not parse is an error: replacing it would orphan the registered validator.
pub(super) fn persisted_validator_id(
    rec: &QueryValue,
    db: &str,
    repo: &str,
    table: &str,
) -> Result<RecordId, BatchError> {
    let stored = match rec.get(SCHEMA_VALIDATOR_ID_FIELD) {
        None | Some(QueryValue::Null) => return Ok(RecordId::new()),
        Some(value) => value.as_str().and_then(|id| id.parse::<RecordId>().ok()),
    };
    stored.ok_or_else(|| {
        err_code(
            "internal_error",
            format!("table '{db}/{repo}/{table}': stored schema_validator_id is corrupt"),
        )
    })
}
