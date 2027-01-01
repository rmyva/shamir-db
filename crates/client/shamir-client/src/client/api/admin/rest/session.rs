//! [`RestSession`]: a REST-only session of this connection's session family.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;

use shamir_connect::common::credential::HolderSigner;
use shamir_connect::common::crypto::sha256;
use shamir_connect::common::handle::SessionHandle;
use shamir_connect::server::rest_nonce::audience::rest_audience_for_authority;
use shamir_connect::server::rest_nonce::layout::{
    encode_authorization_header, encode_request_id_header, encode_rest_proof_header,
    HEADER_AUTHORIZATION, HEADER_SHAMIR_PROOF, HEADER_SHAMIR_REQUEST_ID, HEADER_SHAMIR_REST_NONCE,
    REST_CONTENT_TYPE, REST_NONCE_BYTES, REST_PING_PATH, REST_REQUEST_PATH,
};
use shamir_connect::server::rest_nonce::nonce::RestNonce;
use shamir_connect::server::rest_nonce::transcript::{
    build_rest_request_proof_transcript, RestRequestProofFields,
};
use shamir_query_builder::batch::Batch;
use shamir_query_builder::wire::admin::{issue_rest_nonces, open_rest_session};
use shamir_query_types::batch::{BatchRequest, BatchResponse};
use shamir_query_types::read::ScopeTable;
use shamir_query_types::wire::{DbRequest, DbResponse};
use tokio_rustls::TlsConnector;
use zeroize::Zeroizing;

use super::http::exchange;
use super::prepared::RestPreparedRequest;
use super::trust::pinned_connector;
use crate::client::api::codec::decode_reply_of_any_version;
use crate::client::api::request::execute_slot_check::check_batch_reply_slots;
use crate::client::api::{encode_request_into, validate_records_for_ops};
use crate::client::handshake::negotiate_query_version;
use crate::client::transport::{build_connector, WssTrust};
use crate::client::{effective_timeout, request_deadline, Client, DEFAULT_REQUEST_TIMEOUT};
use crate::error::ClientError;
use crate::interner_cache::ops::retired_by;
use crate::interner_cache::ops::scoping::Declaration;
use crate::interner_cache::{NameScopes, NamedBuildError, NamedReply};
use crate::receipts::Refusal;
use crate::LostOutcome;

/// A REST session for one HTTPS authority.
///
/// It lives as long as the connection that opened it: closing or reconnecting
/// that connection ends it, and opening another one replaces it. Every request
/// takes a fresh one-use nonce over that connection, then goes over HTTPS.
/// Only `ping` and stateless requests are served there: no transactions,
/// cursors, subscriptions, credential administration or replication.
pub struct RestSession {
    authority: String,
    audience: String,
    handle: SessionHandle,
    generation: u64,
    generation_nonce: Zeroizing<[u8; 32]>,
    holder: Arc<HolderSigner>,
    connector: TlsConnector,
    /// Only the certificate the connection names is accepted: whoever answers
    /// is the server, not a proxy.
    pinned: bool,
    expires_at_ns: u64,
    /// Query-language major negotiated from the REST grant's OWN announced
    /// range (#2618); stamped into every request body of this session.
    server_query_version: u8,
    next_request_id: AtomicU32,
    request_timeout: Option<Duration>,
}

impl core::fmt::Debug for RestSession {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("RestSession")
            .field("authority", &self.authority)
            .field("generation", &self.generation)
            .finish_non_exhaustive()
    }
}

fn exact32(bytes: &[u8], what: &str) -> Result<[u8; 32], ClientError> {
    bytes
        .try_into()
        .map_err(|_| ClientError::Protocol(format!("{what} must be 32 bytes")))
}

/// The statuses the listener answers with before it dispatches anything. A
/// proxy can give 408, 429 and 503 after it forwarded the request.
fn status_outcome(status: u16, sent: LostOutcome, pinned: bool) -> LostOutcome {
    match status {
        400 | 401 | 403 | 404 | 405 | 411 | 413 | 415 | 431 => LostOutcome::NothingApplied,
        408 | 429 | 503 if pinned => LostOutcome::NothingApplied,
        _ => sent,
    }
}

/// What a failed exchange means: once bytes left, the reply is what is
/// missing; before that, nothing reached the listener.
fn exchange_error(error: ClientError, sent: bool, outcome: LostOutcome) -> ClientError {
    match error {
        error if sent => ClientError::RestOutcomeUnknown {
            detail: error.to_string(),
            outcome,
        },
        ClientError::Io(error) => ClientError::RestNotSent {
            detail: error.to_string(),
        },
        error => error,
    }
}

/// An unreadable reply to a sent request leaves its effect unknown.
fn decode_reply(body: &[u8], outcome: LostOutcome) -> Result<DbResponse, ClientError> {
    let response = decode_reply_of_any_version(body).map_err(|error| match error {
        refusal @ ClientError::Db { .. } => refusal,
        error => ClientError::RestOutcomeUnknown {
            detail: error.to_string(),
            outcome,
        },
    })?;
    crate::visibility::map_response(response)
}

impl Client {
    /// Open the REST session for `authority`, the `host[:port]` of the
    /// server's REST listener. The listener's certificate is pinned to the
    /// one this connection names; see [`RestSession::with_trust`].
    pub async fn open_rest_session(&self, authority: &str) -> Result<RestSession, ClientError> {
        let audience = rest_audience_for_authority(authority).ok_or_else(|| {
            ClientError::not_sent("REST authority must be a lowercase host[:port]")
        })?;
        let reply = self.roundtrip(&open_rest_session(authority)).await?;
        let DbResponse::RestSessionOpened {
            handle,
            generation,
            generation_nonce,
            certificate_sha256,
            expires_at_ns,
            query_version_min,
            query_version_max,
        } = reply
        else {
            return Err(ClientError::Protocol(
                "expected RestSessionOpened response".into(),
            ));
        };
        // The REST grant's OWN announced range is negotiated HERE, before the
        // session is handed out, so an incompatible grant fails before the
        // first REST request (#2618).
        let server_query_version = negotiate_query_version(query_version_min, query_version_max)?;
        Ok(RestSession {
            authority: authority.to_owned(),
            audience,
            handle: SessionHandle::from_bytes(exact32(&handle, "REST handle")?),
            generation,
            generation_nonce: Zeroizing::new(exact32(&generation_nonce, "generation nonce")?),
            holder: Arc::clone(&self.holder),
            connector: pinned_connector(exact32(&certificate_sha256, "certificate hash")?)?,
            pinned: true,
            expires_at_ns,
            server_query_version,
            next_request_id: AtomicU32::new(1),
            request_timeout: self.request_timeout,
        })
    }
}

impl RestSession {
    /// Trust `trust` for the REST listener instead of the pinned certificate,
    /// for a TLS-terminating proxy in front of it. A `408`, `429` or `503` to a
    /// write then leaves its outcome unknown: the proxy may have forwarded it.
    pub fn with_trust(mut self, trust: &WssTrust) -> Result<Self, ClientError> {
        self.connector = build_connector(trust)?;
        self.pinned = false;
        Ok(self)
    }

    /// Deadline of every request of this session instead of the connection's;
    /// zero is none.
    pub fn with_request_timeout(mut self, timeout: Duration) -> Self {
        self.request_timeout = Some(timeout);
        self
    }

    /// The authority requests are sent to.
    pub fn authority(&self) -> &str {
        &self.authority
    }

    /// Absolute session expiry (unix nanoseconds).
    pub fn expires_at_ns(&self) -> u64 {
        self.expires_at_ns
    }

    /// The query-language major negotiated from the REST grant's announced
    /// range (#2618); stamped into every request body of this session.
    pub fn query_version(&self) -> u8 {
        self.server_query_version
    }

    /// `GET /shamir/v1/ping`. Unauthenticated: it only shows the listener
    /// answers.
    pub async fn ping(&self) -> Result<(), ClientError> {
        let message = format!(
            "GET {REST_PING_PATH} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n",
            self.authority
        );
        let sent = AtomicBool::new(false);
        let ping = exchange(&self.connector, &self.authority, message.as_bytes(), &sent);
        let outcome = match effective_timeout(self.request_timeout, Some(DEFAULT_REQUEST_TIMEOUT)) {
            Some(budget) => match tokio::time::timeout(budget, ping).await {
                Ok(outcome) => outcome,
                Err(_) => Err(ClientError::RequestTimeout(
                    budget,
                    LostOutcome::NothingApplied,
                )),
            },
            None => ping.await,
        };
        // A ping changes nothing.
        let (status, _) = outcome.map_err(|error| {
            exchange_error(
                error,
                sent.load(Ordering::Acquire),
                LostOutcome::NothingApplied,
            )
        })?;
        match status {
            200 => Ok(()),
            status => Err(ClientError::RestStatus {
                status,
                outcome: LostOutcome::NothingApplied,
            }),
        }
    }

    /// Sign `request` with a fresh nonce taken over `client`, the connection
    /// that opened this session. What a DDL of the request retires is discarded
    /// here, so also for a request the caller carries itself.
    pub async fn prepare(
        &self,
        client: &Client,
        request: &DbRequest,
    ) -> Result<RestPreparedRequest, ClientError> {
        client.check_declared(request)?;
        client.forget_retired(&retired_by(request));
        let mut body = Vec::new();
        encode_request_into(
            &mut body,
            &stamped_query_version(request, self.server_query_version),
        )?;
        // Without a nonce `request` itself is not sent.
        let reply = client
            .roundtrip(&issue_rest_nonces(1))
            .await
            .map_err(ClientError::before_sending)?;
        let DbResponse::RestNoncesIssued { nonces, .. } = reply else {
            return Err(ClientError::not_sent("expected RestNoncesIssued response"));
        };
        let nonce = nonces
            .get(..REST_NONCE_BYTES)
            .ok_or_else(|| ClientError::not_sent("no REST nonce issued"))?;
        let nonce = exact32(nonce, "REST nonce").map_err(ClientError::before_sending)?;
        let nonce = RestNonce::from_bytes(nonce);
        let request_id = self.next_request_id.fetch_add(1, Ordering::Relaxed);
        let fields = RestRequestProofFields {
            handle_digest: self.handle.digest(),
            generation: self.generation,
            generation_nonce: *self.generation_nonce,
            request_nonce: *nonce.as_bytes(),
            audience: self.audience.clone(),
            authority: self.authority.clone(),
            method: "POST".to_owned(),
            path: REST_REQUEST_PATH.to_owned(),
            content_type: REST_CONTENT_TYPE.to_owned(),
            request_id,
            body_sha256: sha256(&body),
        };
        let proof = self
            .holder
            .prove(&build_rest_request_proof_transcript(&fields));
        Ok(RestPreparedRequest {
            method: fields.method,
            path: fields.path,
            headers: vec![
                ("Content-Type", fields.content_type),
                (
                    HEADER_AUTHORIZATION,
                    encode_authorization_header(&self.handle),
                ),
                (HEADER_SHAMIR_REST_NONCE, nonce.to_wire_string()),
                (HEADER_SHAMIR_PROOF, encode_rest_proof_header(&proof)),
                (
                    HEADER_SHAMIR_REQUEST_ID,
                    encode_request_id_header(request_id),
                ),
            ],
            body,
            deadline: request_deadline(self.request_timeout, request),
            outcome: LostOutcome::of(request),
            refusal: Refusal::of(request),
        })
    }

    /// Send a prepared request once.
    ///
    /// Once bytes left, every failure to read a reply is
    /// [`ClientError::RestOutcomeUnknown`]: a write may have been applied.
    pub async fn send(&self, prepared: RestPreparedRequest) -> Result<DbResponse, ClientError> {
        let (outcome, refusal) = (prepared.outcome, prepared.refusal);
        decode_reply(&self.exchange_body(prepared).await?, outcome)
            .map_err(|error| refusal.apply(error))
    }

    /// The reply body of one prepared request.
    async fn exchange_body(&self, prepared: RestPreparedRequest) -> Result<Vec<u8>, ClientError> {
        let message = prepared.to_http(&self.authority);
        let sent = AtomicBool::new(false);
        let call = exchange(&self.connector, &self.authority, &message, &sent);
        let outcome = match prepared.deadline {
            Some(budget) => match tokio::time::timeout(budget, call).await {
                Ok(outcome) => outcome,
                Err(_) => Err(ClientError::RequestTimeout(
                    budget,
                    LostOutcome::NothingApplied,
                )),
            },
            None => call.await,
        };
        let (status, body) = outcome.map_err(|error| {
            exchange_error(error, sent.load(Ordering::Acquire), prepared.outcome)
        })?;
        if status != 200 {
            return Err(ClientError::RestStatus {
                status,
                outcome: status_outcome(status, prepared.outcome, self.pinned),
            });
        }
        Ok(body)
    }

    /// Prepare and send one request. Never retries.
    pub async fn request(
        &self,
        client: &Client,
        request: &DbRequest,
    ) -> Result<DbResponse, ClientError> {
        self.exchange_request(client, request).await
    }

    /// Run a stateless batch over REST. Field names are lowered to ids by the
    /// caller and the rows come back under ids, as for [`Client::execute`];
    /// [`Self::execute_named`] takes and returns names. Like `execute`, it
    /// declares the dictionaries of what the batch reads, sends it once more
    /// after a `dictionary_mismatch` (a dictionary being fetched over
    /// `client`) and discards what a DDL of the batch retires.
    pub async fn execute(
        &self,
        client: &Client,
        db: &str,
        batch: BatchRequest,
    ) -> Result<BatchResponse, ClientError> {
        Ok(self.execute_declared(client, db, batch).await?.0)
    }

    /// [`Client::execute_named`] over REST: a batch written with field names,
    /// its rows keyed by names. Names are learned and registered over `client`.
    /// A subscription is not granted here.
    pub async fn execute_named<F, T>(
        &self,
        client: &Client,
        db: &str,
        build: F,
    ) -> Result<NamedReply<T>, ClientError>
    where
        F: Fn(&mut Batch, &NameScopes) -> Result<T, NamedBuildError>,
    {
        client
            .execute_named_via(db, build, move |batch| async move {
                let (response, scopes) = self.execute_declared(client, db, batch).await?;
                Ok::<_, ClientError>((response, Vec::new(), scopes))
            })
            .await
    }

    /// [`Self::execute`], also returning the scope table that was sent.
    async fn execute_declared(
        &self,
        client: &Client,
        db: &str,
        mut batch: BatchRequest,
    ) -> Result<(BatchResponse, Vec<ScopeTable>), ClientError> {
        let op_count = batch.queries.len();
        let declaration = client.declare_cached(db, &mut batch);
        let mut request = execute_request(self.server_query_version, db, batch);
        let reply = self
            .exchange_declaring(client, db, &mut request, &declaration)
            .await?;
        let response = batch_of(reply, op_count)?;
        let scopes = match request {
            DbRequest::Execute { batch, .. } => batch.scopes,
            _ => Vec::new(),
        };
        Ok((response, scopes))
    }

    async fn exchange_declaring(
        &self,
        client: &Client,
        db: &str,
        request: &mut DbRequest,
        declaration: &Declaration,
    ) -> Result<DbResponse, ClientError> {
        let reply = self.exchange_request(client, request).await;
        if declaration.refused(request, reply.as_ref()) {
            if let DbRequest::Execute { batch, .. } = request {
                if client.redeclare(db, batch, declaration).await? {
                    return self.exchange_request(client, request).await;
                }
            }
        }
        reply
    }

    /// [`Self::execute`] that declares nothing on its own; see
    /// [`Client::execute_as_built`].
    pub async fn execute_as_built(
        &self,
        client: &Client,
        db: &str,
        batch: BatchRequest,
    ) -> Result<BatchResponse, ClientError> {
        let op_count = batch.queries.len();
        let request = execute_request(self.server_query_version, db, batch);
        let reply = self.exchange_request(client, &request).await?;
        batch_of(reply, op_count)
    }

    /// One request and its reply: the one path of this session.
    async fn exchange_request(
        &self,
        client: &Client,
        request: &DbRequest,
    ) -> Result<DbResponse, ClientError> {
        let prepared = self.prepare(client, request).await?;
        let (outcome, refusal) = (prepared.outcome, prepared.refusal);
        let body = self.exchange_body(prepared).await;
        // Whatever the outcome, names of a dropped repo must not be reused.
        client.forget_retired(&retired_by(request));
        let body = body?;
        if let DbRequest::Execute { batch, .. } = request {
            validate_records_for_ops(&body, batch)?;
        }
        decode_reply(&body, outcome).map_err(|error| refusal.apply(error))
    }
}

/// Stamp the REST session's negotiated major on every request body that
/// carries a query version (#2618), matching the native client's request path.
/// Requests without a query-version member are returned unchanged.
fn stamped_query_version(request: &DbRequest, query_version: u8) -> DbRequest {
    let mut stamped = request.clone();
    match &mut stamped {
        DbRequest::WaitForVisibility {
            query_version: v, ..
        }
        | DbRequest::Execute {
            query_version: v, ..
        }
        | DbRequest::TxBegin {
            query_version: v, ..
        }
        | DbRequest::TxExecute {
            query_version: v, ..
        }
        | DbRequest::TxCommit {
            query_version: v, ..
        }
        | DbRequest::CreateCursor {
            query_version: v, ..
        } => *v = u32::from(query_version),
        _ => {}
    }
    stamped
}

fn execute_request(query_version: u8, db: &str, batch: BatchRequest) -> DbRequest {
    DbRequest::Execute {
        query_version: u32::from(query_version),
        db: db.to_owned(),
        batch,
    }
}

fn batch_of(reply: DbResponse, op_count: usize) -> Result<BatchResponse, ClientError> {
    let DbResponse::Batch { response } = reply else {
        return Err(ClientError::Protocol("expected Batch response".into()));
    };
    check_batch_reply_slots(&response, op_count)?;
    Ok(response)
}

#[cfg(test)]
#[path = "tests/session_status_tests.rs"]
mod session_status_tests;
