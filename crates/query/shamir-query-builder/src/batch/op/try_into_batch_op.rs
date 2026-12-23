use shamir_query_types::batch::BatchOp;
use shamir_query_types::read::ScopeTable;

use crate::write::BuilderError;

/// Fallible counterpart of [`IntoBatchOp`]: convert `self` into a [`BatchOp`],
/// returning a typed [`BuilderError`] when a required builder field was never
/// set, instead of panicking.
///
/// Implemented for the five write/DDL builder types whose `build()` methods
/// return `Result<_, BuilderError>` because a required field was never set:
/// - [`crate::write::Update`]
/// - [`crate::write::Upsert`]
/// - [`crate::write::Delete`]
/// - [`crate::ddl::AddSchemaRuleBuilder`]
/// - [`crate::ddl::AlterSubscriptionBuilder`]
///
/// and for every HMAC-gated builder (RV-QUERY-BUILDER-E6F53E38), whose
/// `build()` is fallible for the same reason: a required `.hmac(tag)` was
/// never attached. Those impls live next to their builders in `crate::ddl`.
/// They intentionally have NO `IntoBatchOp` impl — gating must not be
/// bypassable via `Batch::op`.
///
/// Use this via [`crate::batch::Batch::try_op`] (the fallible mirror of
/// [`crate::batch::Batch::op`]) or the named `try_*` convenience methods
/// ([`crate::batch::Batch::try_update`], …) to surface a malformed op as a
/// typed error rather than a panic.
pub trait TryIntoBatchOp {
    /// Convert into a [`BatchOp`], or return the typed [`BuilderError`]. A
    /// bare op cannot carry a dictionary, so a repo scope is refused here.
    fn try_into_batch_op(self) -> Result<BatchOp, BuilderError>;

    /// [`Self::try_into_batch_op`] plus the repo dictionaries the op was
    /// lowered through: what `Batch::try_op` registers.
    fn try_into_declared(self) -> Result<(BatchOp, Vec<ScopeTable>), BuilderError>
    where
        Self: Sized,
    {
        Ok((self.try_into_batch_op()?, Vec::new()))
    }
}

impl TryIntoBatchOp for crate::write::Update {
    fn try_into_batch_op(self) -> Result<BatchOp, BuilderError> {
        Ok(BatchOp::Update(self.build()?))
    }

    fn try_into_declared(self) -> Result<(BatchOp, Vec<ScopeTable>), BuilderError> {
        let tables = self.scope_tables();
        Ok((BatchOp::Update(self.detached().build()?), tables))
    }
}

impl TryIntoBatchOp for crate::write::Upsert {
    fn try_into_batch_op(self) -> Result<BatchOp, BuilderError> {
        Ok(BatchOp::Set(self.build()?))
    }

    fn try_into_declared(self) -> Result<(BatchOp, Vec<ScopeTable>), BuilderError> {
        let tables = self.scope_tables();
        Ok((BatchOp::Set(self.detached().build()?), tables))
    }
}

impl TryIntoBatchOp for crate::write::Delete {
    fn try_into_batch_op(self) -> Result<BatchOp, BuilderError> {
        Ok(BatchOp::Delete(self.build()?))
    }

    fn try_into_declared(self) -> Result<(BatchOp, Vec<ScopeTable>), BuilderError> {
        let tables = self.scope_tables();
        Ok((BatchOp::Delete(self.detached().build()?), tables))
    }
}

impl TryIntoBatchOp for crate::ddl::AlterSubscriptionBuilder {
    fn try_into_batch_op(self) -> Result<BatchOp, BuilderError> {
        self.build()
    }
}
