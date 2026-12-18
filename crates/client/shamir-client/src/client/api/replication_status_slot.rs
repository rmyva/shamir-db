//! The replication-status expected-slot reader (reply-record ID 8, reader
//! side of task #2072).
//!
//! The slot reader CORRELATES the actual request with the returned record:
//! the entry point builds the `replication_status` batch op under the
//! caller's alias itself (so the alias can never name `list_subscriptions`
//! or ordinary data — the identical outer `subscriptions` key of the
//! unexpanded list records can never enter here), then enforces the slot:
//!
//! - NUMERIC replies must carry the typed record ID 8 with exactly one
//!   record; any other typed reply id, or a generic direct record on a
//!   numeric request, is refused (never silently read as generic data).
//! - NAMED replies keep the legacy convention (the record is a Direct
//!   map): the `{subscriptions: [row...]}` envelope is decoded strictly —
//!   exactly one outer key, and the row classification of
//!   `SeedStatusRow`. A typed record on a named reply is refused (the two
//!   decoders never mix on one body).
//! - Exactly one record per alias: the status op reports one Direct
//!   record even for an empty list, so 0 or 2+ records are protocol
//!   errors. The old `{}` payload and the string `"0"` are not this slot.
//!
//! Named caveat: a position above `i64::MAX` rides the numeric form only —
//! the named producer lowers such an unsigned leaf to a decimal string,
//! which the strict named decode refuses rather than guessing.

use shamir_query_builder::batch::Batch;
use shamir_query_builder::ddl;
use shamir_query_types::admin::SeedSubscriptionLiveStatus;
use shamir_query_types::batch::BatchResponse;
use shamir_query_types::read::{OpSlot, QueryRecord, TypedReplyDto};
use shamir_query_types::wire::preflight::BodyCodec;
use shamir_query_types::wire::{DbRequest, DbResponse, CURRENT_QUERY_LANG_VERSION};
use std::future::Future;

use crate::client::Client;
use crate::error::{client_batch_error, ClientError};

impl Client {
    /// The real replication status (`{subscriptions: [row...]}`, task
    /// #2072), built with the query builder and decoded through the ID 8
    /// expected slot. The writer lane (S8b) is still OFF: named servers
    /// answer with the Direct record, numeric-enabled servers answer with
    /// the typed record — both decode here, and nothing is ever resent
    /// because a reply failed to decode.
    pub async fn replication_status(
        &self,
        db: &str,
        alias: &str,
    ) -> Result<SeedSubscriptionLiveStatus, ClientError> {
        replication_status_via(
            |request| async move { self.roundtrip_with_codec(&request).await },
            db,
            alias,
        )
        .await
    }
}

/// Production core for [`Client::replication_status`]: builds the request
/// with the query builder, sends the exact `DbRequest::Execute` through
/// `send` once, and decodes the expected slot.
pub(crate) async fn replication_status_via<F, Fut>(
    send: F,
    db: &str,
    alias: &str,
) -> Result<SeedSubscriptionLiveStatus, ClientError>
where
    F: FnOnce(DbRequest) -> Fut,
    Fut: Future<Output = Result<(DbResponse, BodyCodec), ClientError>>,
{
    let mut batch = Batch::new();
    let slot = OpSlot(batch.op(alias, ddl::replication_status()).slot());
    let (response, codec) = send(DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: db.to_string(),
        batch: batch.try_build().map_err(client_batch_error)?,
    })
    .await?;
    match response {
        DbResponse::Batch { response } => decode_replication_status(&response, codec, slot, alias),
        other => Err(ClientError::Protocol(format!(
            "expected Batch, got {other:?}"
        ))),
    }
}

/// Decode the replication-status slot out of the response's single record
/// under `alias`. The numeric arm requires the typed reply ID 8 (a Direct
/// numeric substitute — including `{}` or the string `"0"` — is refused);
/// the named arm decodes the strict envelope out of the Direct record.
/// Other aliases of the same batch are untouched.
pub(crate) fn decode_replication_status(
    response: &BatchResponse,
    codec: BodyCodec,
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
    if let QueryRecord::TypedReply(reply) = record {
        if let TypedReplyDto::SeedRepositoryStatusLive(envelope) = &**reply {
            return Ok(envelope.clone());
        }
        return Err(ClientError::Protocol(
            "replication_status numeric payload is not the expected typed reply record".into(),
        ));
    }
    if codec == BodyCodec::Numeric {
        return Err(ClientError::Protocol(
            "replication_status numeric payload is not the expected typed reply record".into(),
        ));
    }
    let QueryRecord::Direct(payload) = record else {
        return Err(ClientError::Protocol(format!(
            "{alias} payload is not a direct record"
        )));
    };
    let bytes = rmp_serde::to_vec_named(payload)
        .map_err(|error| ClientError::Protocol(format!("{alias} payload encode: {error}")))?;
    rmp_serde::from_slice(&bytes)
        .map_err(|error| ClientError::Protocol(format!("{alias} payload decode: {error}")))
}
