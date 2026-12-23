//! [`Delete`] builder for [`DeleteOp`].
//!
//! The WHERE clause is **required** by the wire DTO for safety (see
//! [`Delete::build`]).

use shamir_query_types::filter::Filter;
use shamir_query_types::read::{FieldTarget, ScopeTable};
use shamir_query_types::write::{DeleteOp, DeleteSelect};
use shamir_query_types::TableRef;

use std::rc::Rc;

use crate::dict::{self, require_detached, Detached, FieldResolver};
use crate::write::builder_error::BuilderError;
use crate::write::finite::filter_is_finite;

/// Builder for [`DeleteOp`].
///
/// The WHERE clause is **required** by the wire DTO for safety. Calling
/// [`Delete::build`] without a prior [`Delete::where_`] call returns
/// [`Err(BuilderError::MissingWhereClause)`](BuilderError::MissingWhereClause)
/// rather than silently deleting every row in the table.
pub struct Delete {
    table_ref: TableRef,
    where_clause: Option<Filter>,
    select: Option<DeleteSelect>,
    expected_version: Option<u64>,
    /// Optional dictionary scope for scope-table auto-attachment via
    /// `Batch::try_delete` / `try_delete_after` (FK1 §B.6). A Delete's
    /// filter is already lowered by the caller, so this carries no lowering
    /// role — only the repo/incarnation table entry.
    scope: Option<Rc<dyn FieldResolver>>,
}

/// Create a [`Delete`] builder targeting the given table (default repo).
pub fn delete(table: impl Into<String>) -> Delete {
    Delete::from_table(table)
}

impl Delete {
    /// Create a delete targeting `table` in the default repo.
    pub fn from_table(table: impl Into<String>) -> Self {
        Self {
            table_ref: TableRef::new(table),
            where_clause: None,
            select: None,
            expected_version: None,
            scope: None,
        }
    }

    /// Create a delete targeting `table` in a specific `repo`.
    pub fn with_repo(repo: impl Into<String>, table: impl Into<String>) -> Self {
        let table = table.into();
        Self {
            table_ref: TableRef::with_repo(repo, table.clone()),
            ..Self::from_table(table)
        }
    }

    /// Set the WHERE filter (required).
    pub fn where_(mut self, filter: Filter) -> Self {
        self.where_clause = Some(filter);
        self
    }

    /// Request that the server return the deleted records (all fields).
    pub fn returning(mut self) -> Self {
        self.select = Some(DeleteSelect { fields: None });
        self
    }

    /// Request that the server return specific fields of the deleted
    /// records. Each field is a one-segment textual name resolved through
    /// `scope`.
    pub fn returning_fields(
        mut self,
        scope: &dyn FieldResolver,
        fields: impl IntoIterator<Item = impl Into<String>>,
    ) -> Result<Self, BuilderError> {
        let mut targets = Vec::new();
        for field in fields {
            let path =
                dict::single_segment(scope, field.into()).map_err(BuilderError::Dictionary)?;
            targets.push(FieldTarget::Source(path));
        }
        self.select = Some(DeleteSelect {
            fields: Some(targets),
        });
        Ok(self)
    }

    /// Set the optimistic-concurrency (CAS) version guard.
    pub fn expected_version(mut self, version: u64) -> Self {
        self.expected_version = Some(version);
        self
    }

    /// Bind the dictionary scope whose repo/incarnation entry is attached
    /// automatically when this builder is registered through `Batch::try_delete`.
    pub fn scoped(mut self, scope: Rc<dyn FieldResolver>) -> Self {
        self.scope = Some(scope);
        self
    }

    /// Repo scope table entries of the bound dictionary scope (FK1 §B.6).
    pub(crate) fn scope_tables(&self) -> Vec<ScopeTable> {
        self.scope
            .as_ref()
            .map(|scope| scope.scope_tables())
            .unwrap_or_default()
    }

    /// The same builder over a [`Detached`] scope, for a caller that declares
    /// the repository itself.
    pub(crate) fn detached(mut self) -> Self {
        self.scope = self
            .scope
            .map(|scope| Rc::new(Detached(scope)) as Rc<dyn FieldResolver>);
        self
    }

    /// Consume the builder and produce the wire DTO.
    ///
    /// Refuses without a WHERE clause, or when the bound scope declares a
    /// repository (use [`crate::batch::Batch::try_delete`]).
    pub fn build(self) -> Result<DeleteOp, BuilderError> {
        if let Some(scope) = &self.scope {
            require_detached(&**scope)?;
        }
        let where_clause = self.where_clause.ok_or(BuilderError::MissingWhereClause)?;
        if !filter_is_finite(&where_clause) {
            return Err(BuilderError::NonFiniteFloat);
        }
        Ok(DeleteOp {
            delete_from: self.table_ref,
            where_clause,
            select: self.select,
            expected_version: self.expected_version,
        })
    }
}
