//! [`Upsert`] builder for [`SetOp`].
//!
//! FK1: upsert map keys (both sides) are `K(F)`-keyed `DVal` maps; a scalar
//! upsert key remains a record key (a plain `DVal` scalar).

use std::rc::Rc;

use shamir_query_types::read::ScopeTable;
use shamir_query_types::write::DVal;
use shamir_query_types::write::SetOp;
use shamir_query_types::TableRef;

use crate::dict::{require_detached, Detached, FieldResolver, LocalFieldDictionary};
use crate::write::builder_error::BuilderError;
use crate::write::ops::doc::Doc;

/// Builder for [`SetOp`] (upsert: update-if-exists, insert-if-not).
pub struct Upsert {
    /// Dictionary scope used to lower textual field spellings (set via
    /// [`Upsert::scoped`]; empty by default — every textual field refuses).
    scope: Rc<dyn FieldResolver>,
    table_ref: TableRef,
    key: Option<UpsertKey>,
    value: Option<Doc>,
}

/// Upsert key: a scalar record key or a full record document (lowered at
/// build time).
#[derive(Debug, Clone)]
pub enum UpsertKey {
    /// Scalar record key (`DVal` scalar — stays a record key).
    Scalar(DVal),
    /// Document key (map lowered through the dictionary scope).
    Doc(Doc),
}

/// Create an [`Upsert`] builder targeting the given table (default repo).
pub fn upsert(table: impl Into<String>) -> Upsert {
    Upsert::table(table)
}

impl Upsert {
    /// Create an upsert targeting `table` in the default repo.
    pub fn table(table: impl Into<String>) -> Self {
        Self {
            scope: Rc::new(LocalFieldDictionary::new()),
            table_ref: TableRef::new(table),
            key: None,
            value: None,
        }
    }

    /// Create an upsert targeting `table` in a specific `repo`.
    pub fn with_repo(repo: impl Into<String>, table: impl Into<String>) -> Self {
        let table = table.into();
        Self {
            table_ref: TableRef::with_repo(repo, table.clone()),
            ..Self::table(table)
        }
    }

    /// Set a scalar record key (e.g. an id string).
    pub fn key_scalar(mut self, key: impl Into<String>) -> Self {
        self.key = Some(UpsertKey::Scalar(DVal::String(key.into())));
        self
    }

    /// Set a document key (lowered through the scope at build time).
    pub fn key(mut self, doc: Doc) -> Self {
        self.key = Some(UpsertKey::Doc(doc));
        self
    }

    /// Set the value to upsert.
    pub fn value(mut self, doc: Doc) -> Self {
        self.value = Some(doc);
        self
    }

    /// Bind the dictionary scope used at `build` time.
    pub fn scoped(mut self, scope: Rc<dyn FieldResolver>) -> Self {
        self.scope = scope;
        self
    }

    /// Repo scope table entries of the bound dictionary scope (FK1 §B.6),
    /// attached automatically when this builder is registered through
    /// `Batch::try_upsert` / `try_upsert_after`.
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
    /// Refuses if key/value were never set, a textual key could not be
    /// resolved, the record could not be encoded, or the bound scope declares
    /// a repository (use [`crate::batch::Batch::try_upsert`]).
    pub fn build(self) -> Result<SetOp, BuilderError> {
        require_detached(&*self.scope)?;
        let key = match self.key.ok_or(BuilderError::MissingKey)? {
            UpsertKey::Scalar(dval) => dval,
            UpsertKey::Doc(doc) => doc.build(&*self.scope)?,
        };
        let value = self
            .value
            .ok_or(BuilderError::MissingValue)?
            .build(&*self.scope)?;
        Ok(SetOp {
            set: self.table_ref,
            key,
            value,
        })
    }
}
