//! Typed batch execution: the same send path as [`Client::execute`]
//! plus the checked subscription grant slots, so typed reply slots (export
//! receipts, changes-since, schema-migration families) can enforce the
//! expected typed record and refuse a reply that is not one.

use shamir_query_types::batch::{BatchRequest, BatchResponse};
use shamir_query_types::read::ScopeTable;
use shamir_query_types::wire::{DbRequest, DbResponse};

use super::execute_slot_check::check_batch_reply_slots;

use crate::client::subscription::CheckedSlot;
use crate::client::Client;
use crate::error::ClientError;

impl Client {
    /// Public variant of [`Client::execute`] that additionally returns the
    /// CHECKED subscription grant slots of the reply: one
    /// [`CheckedSlot`] per executed, returned subscribe / unsubscribe
    /// alias, carrying the EXACT unsigned ids (`subscribe_push` input —
    /// ids above `i64::MAX` stay exact; the projected
    /// `QueryResult.value` integer keeps only the legacy named cast and
    /// is never a source of ids). Additive surface: [`Client::execute`]'s
    /// signature and default behavior are unchanged.
    pub async fn execute_with_grants(
        &self,
        db: &str,
        batch: BatchRequest,
    ) -> Result<(BatchResponse, Vec<CheckedSlot>), ClientError> {
        self.execute_full(db, batch).await
    }

    /// Shared execution body of [`Self::execute`] and
    /// [`Self::execute_with_grants`].
    async fn execute_full(
        &self,
        db: &str,
        batch: BatchRequest,
    ) -> Result<(BatchResponse, Vec<CheckedSlot>), ClientError> {
        let (response, grants, _) = self.execute_declared(db, batch).await?;
        Ok((response, grants))
    }

    /// [`Self::execute_with_grants`], also returning the scope table that was
    /// sent: the dictionaries the reply's ids belong to.
    pub(crate) async fn execute_declared(
        &self,
        db: &str,
        batch: BatchRequest,
    ) -> Result<(BatchResponse, Vec<CheckedSlot>, Vec<ScopeTable>), ClientError> {
        // §B3: the ambient interner epoch-delta channel is TOMBSTONED on
        // the numeric wire (BatchRequest.11 `interner_epochs` and
        // BatchResponse.6 `interner_delta`): the client neither advertises
        // epochs before sending nor merges a delta after the reply. Ids
        // reach the cache only through the explicit dump/refresh/touch ops.
        let op_count = batch.queries.len();
        let mut req = DbRequest::Execute {
            query_version: u32::from(self.server_query_version()),
            db: db.to_string(),
            batch,
        };
        let (response, grants) = match self.roundtrip_declaring(&mut req).await? {
            (DbResponse::Batch { response }, grants) => (response, grants),
            _ => return Err(ClientError::Protocol("expected Batch response".into())),
        };

        check_batch_reply_slots(&response, op_count)?;

        let scopes = match req {
            DbRequest::Execute { batch, .. } => batch.scopes,
            _ => Vec::new(),
        };
        Ok((response, grants, scopes))
    }
}

impl Client {
    /// [`Client::execute`] that declares nothing on its own: for a binding that
    /// lowers field names and declares their dictionaries itself, and for the
    /// dictionary control ops.
    ///
    /// cancel-safe: NO — a cancelled call may still have been applied.
    pub async fn execute_as_built(
        &self,
        db: &str,
        batch: BatchRequest,
    ) -> Result<BatchResponse, ClientError> {
        let op_count = batch.queries.len();
        let request = DbRequest::Execute {
            query_version: u32::from(self.server_query_version()),
            db: db.to_string(),
            batch,
        };
        let DbResponse::Batch { response } = self.roundtrip(&request).await? else {
            return Err(ClientError::Protocol("expected Batch response".into()));
        };
        check_batch_reply_slots(&response, op_count)?;
        Ok(response)
    }

    /// Send `request` as built and return its reply; a refusal is an error.
    /// For bindings that lower requests themselves. The caller signs what the
    /// server gates by HMAC, and does not use it for what changes this client's
    /// own state ([`Client::change_password`], [`Client::logout`]).
    ///
    /// cancel-safe: NO — a cancelled call may still have been applied.
    pub async fn send_request(&self, request: &DbRequest) -> Result<DbResponse, ClientError> {
        self.roundtrip(request).await
    }
}

impl Client {
    /// Run `batch` inside the open transaction `tx_handle` (see
    /// [`Client::tx_begin`]). Nothing is committed, so
    /// `BatchResponse::transaction` stays `None`. The server refuses
    /// `visibility_wait` here and applies no per-batch `durability`; both
    /// belong to the commit. `limits` bounds this batch.
    ///
    /// cancel-safe: NO — a cancelled call may still have staged its writes.
    pub async fn tx_execute(
        &self,
        db: &str,
        tx_handle: u64,
        batch: BatchRequest,
    ) -> Result<BatchResponse, ClientError> {
        let op_count = batch.queries.len();
        let mut request = DbRequest::TxExecute {
            query_version: u32::from(self.server_query_version()),
            db: db.to_string(),
            tx_handle,
            batch,
        };
        let (DbResponse::TxBatch { response }, _) = self.roundtrip_declaring(&mut request).await?
        else {
            return Err(ClientError::Protocol("expected TxBatch response".into()));
        };
        check_batch_reply_slots(&response, op_count)?;
        Ok(response)
    }
}

impl Client {
    /// Build and send a single-op batch through the ordinary execute path,
    /// returning the decoded response and the builder-assigned op slot the
    /// typed reply must arrive under.
    pub(crate) async fn execute_single_typed_op(
        &self,
        db: &str,
        alias: &str,
        op: shamir_query_types::batch::BatchOp,
    ) -> Result<(BatchResponse, shamir_query_types::read::OpSlot), ClientError> {
        let mut batch = shamir_query_builder::batch::Batch::new();
        let slot = shamir_query_types::read::OpSlot(batch.op(alias, op).slot());
        let batch = batch
            .try_build()
            .map_err(crate::error::client_batch_error)?;
        let response = self.execute(db, batch).await?;
        Ok((response, slot))
    }
}
