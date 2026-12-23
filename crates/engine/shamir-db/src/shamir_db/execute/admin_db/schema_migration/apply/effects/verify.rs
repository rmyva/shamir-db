//! The check of one operation's effect, by its family.

use shamir_query_types::admin::types::schema_migration::SchemaMigrationOp;
use shamir_types::core::own_frame::on_heap;

use crate::query::batch::BatchError;

use super::super::super::super::admin_dispatch::ShamirAdminExecutor;
use super::super::super::function_family::{admission, reconcile};
use super::ddl_postconditions;

/// Family verification uses the original intent (not a new catalogue read
/// of the pre-state). In particular a rename needs the original fingerprint.
pub(in super::super) async fn verify_postcondition(
    executor: &ShamirAdminExecutor,
    db: &str,
    operation: &SchemaMigrationOp,
    created_from_absent: bool,
    intent: Option<&str>,
    later: &[SchemaMigrationOp],
) -> Result<String, BatchError> {
    if admission::is_function_family(operation) {
        on_heap(|| reconcile::verify(executor, operation, intent, later)).await
    } else {
        on_heap(|| {
            ddl_postconditions::verify_postcondition(
                executor,
                db,
                operation,
                created_from_absent,
                later,
            )
        })
        .await
    }
}
