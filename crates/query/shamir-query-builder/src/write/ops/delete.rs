//! [`Delete`] builder for [`DeleteOp`].
//!
//! The WHERE clause is **required** by the wire DTO for safety (see
//! [`Delete::build`]).

use shamir_query_types::filter::Filter;
use shamir_query_types::read::FieldTarget;
use shamir_query_types::write::{DeleteOp, DeleteSelect};
use shamir_query_types::TableRef;

use crate::dict::{self, FieldResolver};
use crate::write::builder_error::BuilderError;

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

    /// Consume the builder and produce the wire DTO.
    pub fn build(self) -> Result<DeleteOp, BuilderError> {
        Ok(DeleteOp {
            delete_from: self.table_ref,
            where_clause: self.where_clause.ok_or(BuilderError::MissingWhereClause)?,
            select: self.select,
            expected_version: self.expected_version,
        })
    }
}
