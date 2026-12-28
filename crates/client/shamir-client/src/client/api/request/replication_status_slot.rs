//! The replication-status expected-slot reader (reply-record ID 8, reader
//! side of task #2072).
//!
//! The slot reader CORRELATES the actual request with the returned record:
//! the entry point builds the `replication_status` batch op under the
//! caller's alias itself (so the alias can never name `list_subscriptions`
//! or ordinary data — the identical outer `subscriptions` key of the
//! unexpanded list records can never enter here), then enforces the slot:
//! the reply must carry the typed record ID 8 with exactly one record; any
//! other typed reply id, or a generic direct record, is refused (never
//! silently read as generic data).
//!
//! A position above `i64::MAX` rides the numeric form only; unsigned leaves
//! stay exact.

use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl;
use shamir_query_types::admin::SeedSubscriptionLiveStatus;
use shamir_query_types::batch::BatchResponse;
use shamir_query_types::read::{OpSlot, QueryRecord, TypedReplyDto};
use shamir_query_types::wire::{DbRequest, DbResponse};
use std::future::Future;

use crate::client::Client;
use crate::error::{client_batch_error, ClientError};

impl Client {
    /// The real replication status (`{subscriptions: [row...]}`, task
    /// #2072), built with the query builder and decoded through the ID 8
    /// expected slot. The writer lane (S8b) is still OFF: numeric-enabled
    /// servers answer with the typed record — decoded here, and nothing is
    /// ever resent because a reply failed to decode.
    pub async fn replication_status(
        &self,
        db: &str,
        alias: &str,
    ) -> Result<SeedSubscriptionLiveStatus, ClientError> {
        replication_status_via(
            |request| async move { self.roundtrip(&request).await },
            self.server_query_version(),
            db,
            alias,
        )
        .await
    }
}

/// Production core for [`Client::replication_status`]: builds the request
/// with the query builder, sends the exact `DbRequest::Execute` through
/// `send` once, and decodes the expected slot. `query_version` is the major
/// negotiated for the connection (#2618).
pub(crate) async fn replication_status_via<F, Fut>(
    send: F,
    query_version: u8,
    db: &str,
    alias: &str,
) -> Result<SeedSubscriptionLiveStatus, ClientError>
where
    F: FnOnce(DbRequest) -> Fut,
    Fut: Future<Output = Result<DbResponse, ClientError>>,
{
    let mut batch = Batch::new();
    let slot = OpSlot(batch.op(alias, ddl::replication_status()).slot());
    let response = send(DbRequest::Execute {
        query_version: u32::from(query_version),
        db: db.to_string(),
        batch: batch.try_build().map_err(client_batch_error)?,
    })
    .await?;
    match response {
        DbResponse::Batch { response } => decode_replication_status(&response, slot, alias),
        other => Err(ClientError::Protocol(format!(
            "expected Batch, got {other:?}"
        ))),
    }
}

/// Decode the replication-status slot out of the response's single record
/// under `alias`. The reply must carry the typed reply ID 8 (a generic
/// numeric substitute — including `{}` or the string `"0"` — is refused).
/// Other aliases of the same batch are untouched.
pub(crate) fn decode_replication_status(
    response: &BatchResponse,
    slot: OpSlot,
    alias: &str,
) -> Result<SeedSubscriptionLiveStatus, ClientError> {
    let result = response.results.get(&slot).ok_or_else(|| {
        ClientError::Protocol(format!(
            "op slot {} ({alias}) result missing from batch response",
            slot.0
        ))
    })?;
    let [record] = result.records.as_slice() else {
        return Err(ClientError::Protocol(format!(
            "{alias} result carries exactly one payload record"
        )));
    };
    match record {
        QueryRecord::TypedReply(reply) => match &**reply {
            TypedReplyDto::SeedRepositoryStatusLive(envelope) => Ok(envelope.clone()),
            _ => Err(ClientError::Protocol(
                "replication_status numeric payload is not the expected typed reply record".into(),
            )),
        },
        _ => Err(ClientError::Protocol(
            "replication_status numeric payload is not the expected typed reply record".into(),
        )),
    }
}
