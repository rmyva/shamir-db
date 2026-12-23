//! [`Update`] builder for [`UpdateOp`].

use shamir_query_types::read::{FieldTarget, ScopeTable};
use shamir_query_types::write::{UpdateOp, UpdateReturnMode, UpdateSelect};
use shamir_query_types::TableRef;

use std::rc::Rc;

use crate::dict::{self, require_detached, Detached, FieldResolver, LocalFieldDictionary};
use crate::write::builder_error::BuilderError;
use crate::write::finite::filter_is_finite;
use crate::write::ops::doc::Doc;

/// Builder for [`UpdateOp`].
pub struct Update {
    /// Dictionary scope used to lower textual field spellings (set via
    /// [`Update::scoped`]; empty by default — every textual field refuses).
    scope: Rc<dyn FieldResolver>,
    table_ref: TableRef,
    where_clause: Option<shamir_query_types::filter::Filter>,
    set_value: Option<Doc>,
    select: Option<UpdateSelect>,
    expected_version: Option<u64>,
}

/// Create an [`Update`] builder targeting the given table (default repo).
pub fn update(table: impl Into<String>) -> Update {
    Update::table(table)
}

impl Update {
    /// Create an update targeting `table` in the default repo.
    pub fn table(table: impl Into<String>) -> Self {
        Self {
            scope: Rc::new(LocalFieldDictionary::new()),
            table_ref: TableRef::new(table),
            where_clause: None,
            set_value: None,
            select: None,
            expected_version: None,
        }
    }

    /// Create an update targeting `table` in a specific `repo`.
    pub fn with_repo(repo: impl Into<String>, table: impl Into<String>) -> Self {
        let table = table.into();
        Self {
            table_ref: TableRef::with_repo(repo, table.clone()),
            ..Self::table(table)
        }
    }

    /// Set the WHERE filter.
    pub fn where_(mut self, filter: shamir_query_types::filter::Filter) -> Self {
        self.where_clause = Some(filter);
        self
    }

    /// Set the fields to update (the `set` payload, lowered at build).
    pub fn set(mut self, doc: Doc) -> Self {
        self.set_value = Some(doc);
        self
    }

    /// Request that the server return matching records with the given
    /// mode (all fields).
    pub fn returning(mut self, mode: UpdateReturnMode) -> Self {
        self.select = Some(UpdateSelect {
            return_mode: mode,
            fields: None,
        });
        self
    }

    /// Request that the server return specific fields with the given mode.
    /// Each field is a one-segment textual name resolved through `scope`.
    pub fn returning_fields(
        mut self,
        mode: UpdateReturnMode,
        scope: &dyn FieldResolver,
        fields: impl IntoIterator<Item = impl Into<String>>,
    ) -> Result<Self, BuilderError> {
        let mut targets = Vec::new();
        for field in fields {
            let path =
                dict::single_segment(scope, field.into()).map_err(BuilderError::Dictionary)?;
            targets.push(FieldTarget::Source(path));
        }
        self.select = Some(UpdateSelect {
            return_mode: mode,
            fields: Some(targets),
        });
        Ok(self)
    }

    /// Set the optimistic-concurrency (CAS) version guard.
    pub fn expected_version(mut self, version: u64) -> Self {
        self.expected_version = Some(version);
        self
    }

    /// Bind the dictionary scope used at `build` time.
    pub fn scoped(mut self, scope: Rc<dyn FieldResolver>) -> Self {
        self.scope = scope;
        self
    }

    /// Repo scope table entries of the bound dictionary scope (FK1 §B.6),
    /// attached automatically when this builder is registered through
    /// `Batch::try_update` / `try_update_after`.
    pub(crate) fn scope_tables(&self) -> Vec<ScopeTable> {
        self.scope.scope_tables()
    }

    /// The same builder over a [`Detached`] scope, for a caller that declares
    /// the repository itself.
    pub(crate) fn detached(mut self) -> Self {
        self.scope = Rc::new(Detached(Rc::clone(&self.scope)));
        self
    }

    /// Consume the builder and produce the wire DTO.
    ///
    /// Refuses if `set` was never called, if a textual key could not be
    /// resolved, if the record could not be encoded, or if the bound scope
    /// declares a repository (use [`crate::batch::Batch::try_update`]).
    pub fn build(self) -> Result<UpdateOp, BuilderError> {
        require_detached(&*self.scope)?;
        let set = match self.set_value {
            Some(doc) => doc.build(&*self.scope)?,
            None => return Err(BuilderError::MissingSetValue),
        };
        if !self.where_clause.iter().all(filter_is_finite) {
            return Err(BuilderError::NonFiniteFloat);
        }
        Ok(UpdateOp {
            update: self.table_ref,
            where_clause: self.where_clause,
            set,
            select: self.select,
            expected_version: self.expected_version,
        })
    }
}
