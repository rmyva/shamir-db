//! `Client` entry points for implicit-batch receipts and the typed
//! `changes_since` read, plus the injectable-send cores the mock-transport
//! tests exercise (the closure IS the transport seam: request construction,
//! one attempt, and response decoding are identical to production).

use std::future::Future;
use std::sync::OnceLock;

use shamir_query_types::admin::ChangesSinceResponse;
use shamir_query_types::batch::{BatchRequest, BatchResponse, VisibilityState, VisibilityWait};
use shamir_query_types::read::{OpSlot, QueryRecord, TypedReplyDto};
use shamir_query_types::wire::{DbRequest, DbResponse};

use super::alias_receipt::AliasReceipt;
use super::extract::extract_receipts;
use crate::error::client_batch_error;
use crate::interner_cache::InternerCacheRegistry;
use crate::{Client, ClientError};

/// Presentation alias (diagnostics only — never travels, never keys results;
/// results are keyed by the builder-assigned numeric [`OpSlot`]).
const CHANGES_SINCE_ALIAS: &str = "changes_since";

impl Client {
    /// Execute a NON-transactional batch and extract per-alias implicit
    /// commit receipts (pending is a committed result — never an error,
    /// never resent; `batch.transactional` is never touched). The ambient
    /// interner epoch/delta channel is tombstoned (§B), so nothing is
    /// advertised or merged here.
    pub async fn execute_with_receipts(
        &self,
        db: &str,
        batch: BatchRequest,
        visibility_wait: Option<VisibilityWait>,
    ) -> Result<(BatchResponse, Vec<AliasReceipt>), ClientError> {
        execute_with_receipts_via(
            |mut req| async move {
                let reply = self.roundtrip_declaring(&mut req).await;
                reply.map(|(response, _)| response)
            },
            u32::from(self.server_query_version()),
            None,
            db,
            batch,
            visibility_wait,
        )
        .await
    }

    /// One-shot `changes_since` journal read, built with the query
    /// builder, typed response includes the sampled `visible_through`
    /// (a settlement sample, NOT a coverage certificate).
    pub async fn changes_since(
        &self,
        db: &str,
        repo: &str,
        cursor: u64,
        limit: Option<u64>,
    ) -> Result<ChangesSinceResponse, ClientError> {
        self.changes_since_with_dictionary(db, repo, cursor, limit)
            .await
            .map(|(response, _)| response)
    }

    /// [`Client::changes_since`] with the dictionary incarnation the events'
    /// values were written under, for [`Client::name_record`]. `None` when
    /// the request declared none.
    pub async fn changes_since_with_dictionary(
        &self,
        db: &str,
        repo: &str,
        cursor: u64,
        limit: Option<u64>,
    ) -> Result<(ChangesSinceResponse, Option<[u8; 16]>), ClientError> {
        self.changes_since_read(db, repo, cursor, limit, false)
            .await
    }

    /// [`Client::changes_since_with_dictionary`] where every change also
    /// names the incarnation of its table, so a table dropped and created
    /// again under its name shows. Older servers refuse the request.
    pub async fn changes_since_with_incarnations(
        &self,
        db: &str,
        repo: &str,
        cursor: u64,
        limit: Option<u64>,
    ) -> Result<(ChangesSinceResponse, Option<[u8; 16]>), ClientError> {
        self.changes_since_read(db, repo, cursor, limit, true).await
    }

    async fn changes_since_read(
        &self,
        db: &str,
        repo: &str,
        cursor: u64,
        limit: Option<u64>,
        incarnations: bool,
    ) -> Result<(ChangesSinceResponse, Option<[u8; 16]>), ClientError> {
        let declared = OnceLock::new();
        let slot = &declared;
        let response = changes_since_via(
            |mut req| async move {
                let reply = self.roundtrip_declaring(&mut req).await;
                if let Some(dictionary) = declared_dictionary(&req, repo) {
                    // Set once: `send` runs once.
                    let _ = slot.set(dictionary);
                }
                reply.map(|(response, _)| response)
            },
            u32::from(self.server_query_version()),
            db,
            repo,
            cursor,
            limit,
            incarnations,
        )
        .await?;
        Ok((response, declared.into_inner()))
    }
}

/// The dictionary incarnation `request` declares for `repo`: the one the
/// server accepted, or it would have refused the request.
fn declared_dictionary(request: &DbRequest, repo: &str) -> Option<[u8; 16]> {
    let DbRequest::Execute { batch, .. } = request else {
        return None;
    };
    let scope = batch.scopes.iter().find(|scope| scope.repo == repo)?;
    <[u8; 16]>::try_from(scope.incarnation.as_slice()).ok()
}

/// Production core for [`Client::execute_with_receipts`]: the WHOLE entry
/// point minus the transport call. The ambient interner epoch/delta channel
/// is tombstoned (§B: `BatchRequest.11 interner_epochs` and
/// `BatchResponse.6 interner_delta`), so the client neither advertises
/// epochs before sending nor merges a response delta afterwards — ids reach
/// the cache only through the explicit dump/refresh/touch ops. The
/// `_interner` seam remains so tests can prove a response delta is ignored.
/// It sets the visibility wait, sends the exact `DbRequest::Execute` through
/// `send` exactly once (the transport owns deadlines; a transport failure
/// is never retried or replayed), and extracts the receipts.
pub(crate) async fn execute_with_receipts_via<F, Fut>(
    send: F,
    query_version: u32,
    _interner: Option<&InternerCacheRegistry>,
    db: &str,
    mut batch: BatchRequest,
    visibility_wait: Option<VisibilityWait>,
) -> Result<(BatchResponse, Vec<AliasReceipt>), ClientError>
where
    F: FnOnce(DbRequest) -> Fut,
    Fut: Future<Output = Result<DbResponse, ClientError>>,
{
    batch.visibility_wait = visibility_wait;
    let request = batch.clone();
    let response = send(DbRequest::Execute {
        query_version,
        db: db.to_string(),
        batch,
    })
    .await?;
    match response {
        DbResponse::Batch { response } => {
            let receipts = extract_receipts(&request, &response)?;
            Ok((response, receipts))
        }
        other => Err(ClientError::Protocol(format!(
            "expected Batch, got {other:?}"
        ))),
    }
}

/// Production core for [`Client::changes_since`]: builds the request with
/// the query builder, sends the exact `DbRequest::Execute` through `send`
/// once, and decodes the typed response.
pub(crate) async fn changes_since_via<F, Fut>(
    send: F,
    query_version: u32,
    db: &str,
    repo: &str,
    cursor: u64,
    limit: Option<u64>,
    incarnations: bool,
) -> Result<ChangesSinceResponse, ClientError>
where
    F: FnOnce(DbRequest) -> Fut,
    Fut: Future<Output = Result<DbResponse, ClientError>>,
{
    let op = crate::builder::ddl::changes_since(cursor).repo(repo);
    let op = match limit {
        Some(limit) => op.limit(limit),
        None => op,
    };
    let op = if incarnations { op.incarnations() } else { op };
    let mut batch = crate::builder::batch::Batch::new();
    let handle = batch.changes_since(CHANGES_SINCE_ALIAS, op);
    // FK1 row 7: aliases never travel; results are keyed by the builder's
    // numeric slot, so carry the exact slot through send and decode.
    let slot = OpSlot(handle.slot());
    let response = send(DbRequest::Execute {
        query_version,
        db: db.to_string(),
        batch: batch.try_build().map_err(client_batch_error)?,
    })
    .await?;
    match response {
        DbResponse::Batch { response } => decode_changes_since(&response, slot),
        other => Err(ClientError::Protocol(format!(
            "expected Batch, got {other:?}"
        ))),
    }
}

/// Production core for [`Client::wait_for_visibility`]: builds the exact
/// `DbRequest::WaitForVisibility` and validates one observation.
pub(crate) async fn wait_for_visibility_via<F, Fut>(
    send: F,
    query_version: u32,
    db: &str,
    repo: &str,
    version: u64,
    wait: VisibilityWait,
) -> Result<VisibilityState, ClientError>
where
    F: FnOnce(DbRequest) -> Fut,
    Fut: Future<Output = Result<DbResponse, ClientError>>,
{
    let request = DbRequest::WaitForVisibility {
        query_version,
        db: db.to_string(),
        repo: repo.to_string(),
        version,
        visibility_wait: wait,
    };
    crate::visibility::observe_once(version, send(request)).await
}

/// Decode the admin payload out of the response's single result record,
/// located by the exact builder-assigned [`OpSlot`] (the alias is kept only
/// for diagnostic display — it never keys the wire response).
pub(crate) fn decode_changes_since(
    response: &BatchResponse,
    slot: OpSlot,
) -> Result<ChangesSinceResponse, ClientError> {
    let result = response.results.get(&slot).ok_or_else(|| {
        ClientError::Protocol(format!(
            "changes_since result missing from batch response at slot {slot:?} (alias {CHANGES_SINCE_ALIAS:?})"
        ))
    })?;
    let [record] = result.records.as_slice() else {
        return Err(ClientError::Protocol(
            "changes_since result carries no payload record".into(),
        ));
    };
    if let QueryRecord::TypedReply(reply) = record {
        if let TypedReplyDto::ChangesSinceResponse(value) = &**reply {
            return Ok(value.clone());
        }
    }
    Err(ClientError::Protocol(
        "changes_since numeric payload is not the expected typed reply record".into(),
    ))
}
