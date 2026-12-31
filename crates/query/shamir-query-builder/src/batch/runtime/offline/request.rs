//! Every request of the protocol as a program without a server builds it.

use std::rc::Rc;

use shamir_query_types::batch::{BatchRequest, VisibilityWait};
use shamir_query_types::read::with_local_field_ids;
use shamir_query_types::wire::codec::wire_encode;
use shamir_query_types::wire::{DbRequest, CURRENT_QUERY_LANG_VERSION};
use shamir_types::types::record_id::RecordId;

use super::{EntryNames, Fields, Offline, OfflineNames};
use crate::batch::{Batch, BuildError, Isolation};
use crate::query::{Query, QueryBuildError};

/// What the `.hmac(..)` of a destructive operation takes where there is no
/// session to make a tag from: `drop_table("old").hmac(UNSIGNED)`. It confirms
/// nothing and is never written; the option of the named form does confirm.
pub const UNSIGNED: &str = "unsigned";

/// A request that becomes the named form and nothing else.
///
/// A batch, a cursor and a point read have a constructor here. Every other
/// request holds no field names, so its [`DbRequest`] converts with `into`:
/// `DbRequest::Ping`, or what the builders of
/// [`wire::admin`](crate::wire::admin) make.
#[derive(Debug, Clone)]
pub struct OfflineRequest {
    request: DbRequest,
    /// Of the root: the body of a batch, the labels of a cursor.
    names: EntryNames,
    fields: Rc<Fields>,
}

impl From<DbRequest> for OfflineRequest {
    /// The batch of a [`DbRequest`] has lost its aliases and names, so writing
    /// it refuses: build it with [`OfflineNames::batch`].
    fn from(request: DbRequest) -> Self {
        Self {
            request,
            names: EntryNames::default(),
            fields: Rc::default(),
        }
    }
}

impl OfflineRequest {
    /// Run `batch` on the database `db`.
    pub fn execute(db: impl Into<String>, batch: Batch<Offline>) -> Result<Self, BuildError> {
        let db = db.into();
        Self::of_batch(batch, |batch| DbRequest::Execute {
            query_version: CURRENT_QUERY_LANG_VERSION,
            db,
            batch,
        })
    }

    /// Run `batch` in the open transaction `tx_handle`.
    pub fn tx_execute(
        db: impl Into<String>,
        tx_handle: u64,
        batch: Batch<Offline>,
    ) -> Result<Self, BuildError> {
        let db = db.into();
        Self::of_batch(batch, |batch| DbRequest::TxExecute {
            query_version: CURRENT_QUERY_LANG_VERSION,
            db,
            tx_handle,
            batch,
        })
    }

    fn of_batch(
        batch: Batch<Offline>,
        root: impl FnOnce(BatchRequest) -> DbRequest,
    ) -> Result<Self, BuildError> {
        let (batch, body, fields) = batch.into_parts()?;
        Ok(Self {
            request: root(batch),
            names: EntryNames {
                body: Some(body),
                ..EntryNames::default()
            },
            fields,
        })
    }

    /// Open a cursor over `query`, whose scope is one of `names`.
    pub fn create_cursor(
        db: impl Into<String>,
        names: &OfflineNames,
        query: Query,
        page_size: u32,
    ) -> Result<Self, QueryBuildError> {
        let (query, labels) = query.detached().build_labelled()?;
        Ok(Self {
            request: DbRequest::CreateCursor {
                query_version: CURRENT_QUERY_LANG_VERSION,
                db: db.into(),
                query,
                page_size,
                scopes: Vec::new(),
            },
            names: EntryNames {
                labels: Some(labels),
                ..EntryNames::default()
            },
            fields: Rc::clone(names.fields()),
        })
    }

    /// Read the record with this key.
    pub fn get_record(
        db: impl Into<String>,
        repo: impl Into<String>,
        table: impl Into<String>,
        key: RecordId,
    ) -> Self {
        let request = DbRequest::GetRecord {
            db: db.into(),
            repo: repo.into(),
            table: table.into(),
            key,
            scopes: Vec::new(),
        };
        request.into()
    }

    /// Open an interactive transaction on one repository.
    pub fn tx_begin(
        db: impl Into<String>,
        repo: impl Into<String>,
        isolation: Option<Isolation>,
    ) -> Self {
        let request = DbRequest::TxBegin {
            query_version: CURRENT_QUERY_LANG_VERSION,
            db: db.into(),
            repo: repo.into(),
            isolation: isolation.map(Into::into),
        };
        request.into()
    }

    /// Commit the open transaction `tx_handle`.
    pub fn tx_commit(
        db: impl Into<String>,
        tx_handle: u64,
        visibility_wait: Option<VisibilityWait>,
    ) -> Self {
        let request = DbRequest::TxCommit {
            query_version: CURRENT_QUERY_LANG_VERSION,
            visibility_wait,
            db: db.into(),
            tx_handle,
        };
        request.into()
    }

    /// Give the open transaction `tx_handle` up.
    pub fn tx_rollback(db: impl Into<String>, tx_handle: u64) -> Self {
        let request = DbRequest::TxRollback {
            db: db.into(),
            tx_handle,
        };
        request.into()
    }

    /// For `shamir-query-named`, which writes the named form from it.
    #[doc(hidden)]
    pub fn into_draft(self) -> Result<Draft, BuildError> {
        let encoded = with_local_field_ids(|| wire_encode(&self.request));
        let wire = encoded.map_err(|error| BuildError::SerializationFailed {
            alias: String::new(),
            reason: error.to_string(),
        })?;
        Ok(Draft {
            wire,
            names: self.names,
            fields: self.fields,
        })
    }
}

/// A request in bytes no server and no codec takes, and what the numbers in them
/// stand for. It has no `Debug`: the bytes may hold a password.
#[doc(hidden)]
pub struct Draft {
    wire: Vec<u8>,
    names: EntryNames,
    fields: Rc<Fields>,
}

impl Draft {
    pub fn wire(&self) -> &[u8] {
        &self.wire
    }

    pub fn names(&self) -> &EntryNames {
        &self.names
    }

    /// The repository and the name of a field id.
    pub fn field(&self, id: u64) -> Option<(Rc<str>, Rc<str>)> {
        self.fields.spelled(id)
    }
}
