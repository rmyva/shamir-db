//! The reply of a `Set` for a caller who may not read the table.

use shamir_engine_query::query::write::{InsertedRecord, SetOp, WriteResult};
use shamir_types::core::interner::Interner;

use crate::write::write_helpers::{dval_to_query_value_named, resolve_computed_dval};

/// Replace the returned rows with the value the operation was given: nothing
/// of the stored row, no `_created` flag, no record id.
pub fn given_set_reply(
    op: &SetOp,
    interner: &Interner,
    result: &mut WriteResult,
) -> Result<(), String> {
    let resolved = resolve_computed_dval(&op.value, interner)?;
    let fields = dval_to_query_value_named(&resolved, interner)?;
    result.records = vec![InsertedRecord { id: None, fields }];
    Ok(())
}
