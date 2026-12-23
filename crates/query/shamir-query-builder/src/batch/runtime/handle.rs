use shamir_query_types::filter::FilterValue;
use shamir_query_types::read::NavStep;

use crate::dict::{DictError, FieldResolver};
use crate::val::{qref_scoped, NavStepInput};

/// A typed reference to an op registered in a [`super::Batch`].
///
/// Returned by `Batch::query`, `Batch::insert`, etc. Its methods produce
/// [`FilterValue::QueryRef`] values carrying the op's **numeric slot**
/// (FK1 row 7: aliases are presentation-only and never travel) plus typed
/// [`NavStep`]s; field spellings resolve through the dictionary scope.
#[derive(Debug, Clone)]
pub struct Handle {
    pub(in crate::batch) alias: String,
    /// Numeric op slot (declaration order), assigned at registration.
    pub(in crate::batch) slot: u64,
}

impl Handle {
    /// The bare alias (presentation-only; never serialized).
    pub fn alias(&self) -> &str {
        &self.alias
    }

    /// The numeric op slot of this op within its batch.
    pub fn slot(&self) -> u64 {
        self.slot
    }

    pub(in crate::batch) fn new(alias: impl Into<String>, slot: u64) -> Self {
        Self {
            alias: alias.into(),
            slot,
        }
    }

    /// Test-only handle for a numeric op slot, without a backing [`Batch`].
    ///
    /// Response-side tests need to key lookups by [`Handle`] without
    /// registering ops; production code must always use handles returned
    /// by `Batch` registration.
    #[cfg(test)]
    pub(crate) fn for_slot(alias: impl Into<String>, slot: u64) -> Self {
        Self::new(alias, slot)
    }

    /// Reference a column across all result rows.
    pub fn column(
        &self,
        scope: &dyn FieldResolver,
        field: impl IntoIterator<Item = NavStepInput>,
    ) -> Result<FilterValue, DictError> {
        let mut steps = vec![NavStepInput::All];
        steps.extend(field);
        qref_scoped(self.slot, scope, steps)
    }

    /// Reference a specific result row by index.
    pub fn row(&self, index: u64) -> RowRef {
        RowRef {
            handle: self.clone(),
            index,
        }
    }

    /// Shorthand for `row(0)`.
    pub fn first(&self) -> RowRef {
        self.row(0)
    }

    /// Reference the entire result (no steps).
    pub fn all(&self) -> FilterValue {
        crate::val::qref_all(self.slot)
    }
}

/// A reference to a specific row of an op's result.
#[derive(Debug, Clone)]
pub struct RowRef {
    handle: Handle,
    index: u64,
}

impl RowRef {
    /// Reference a field on this row (`Key` steps resolve through `scope`).
    pub fn field(
        &self,
        scope: &dyn FieldResolver,
        field: impl IntoIterator<Item = NavStepInput>,
    ) -> Result<FilterValue, DictError> {
        let mut steps = vec![NavStepInput::Index(self.index)];
        steps.extend(field);
        qref_scoped(self.handle.slot, scope, steps)
    }

    /// Reference the whole row.
    pub fn get(&self) -> FilterValue {
        // Index steps carry no dictionary resolution; construction cannot
        // fail.
        crate::val::qref_steps(self.handle.slot, vec![NavStep::Index(self.index)])
    }
}

/// Row-7 projected-column step helper.
pub fn projected_column(slot: u64) -> NavStepInput {
    NavStepInput::Output(slot)
}
