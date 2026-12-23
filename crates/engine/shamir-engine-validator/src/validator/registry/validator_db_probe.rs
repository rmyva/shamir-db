use async_trait::async_trait;
use shamir_query_types::read::FieldId;
use shamir_query_types::TableRef;
use shamir_storage::error::DbResult;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::QueryValue;

/// Tx-scoped read-only relational probes for declarative FK / unique rules.
///
/// Fields are repository-published [`FieldId`]s — probes compare compiled
/// ids, never de-interned names (§C).
#[async_trait]
pub trait ValidatorDbProbe: Send + Sync {
    /// Repository of the written table, when the write path names it.
    fn repo_name(&self) -> Option<&str>;

    async fn exists_in(
        &self,
        table: &TableRef,
        field: FieldId,
        value: &QueryValue,
    ) -> DbResult<bool>;
    async fn exists_in_self(
        &self,
        field: FieldId,
        value: &QueryValue,
        exclude_rid: Option<&RecordId>,
    ) -> DbResult<bool>;
}
