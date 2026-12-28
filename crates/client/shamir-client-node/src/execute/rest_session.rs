//! `RestSession` — the REST session of a connected client.

use std::sync::Arc;
use std::time::Duration;

use napi::bindgen_prelude::*;
use napi_derive::napi;
use tokio::sync::watch;

use shamir_client as core;
use shamir_query_types::wire::codec::wire_decode;
use shamir_query_types::wire::{DbRequest, DbResponse};

use super::batch_reply::{encode_batch_reply, resolve_batch_values, value_plans};
use crate::client::SharedState;
use crate::{encode_wire_buffer, error_reply, infra_error, run_request, snapshot_bytes};

/// REST session of a connected client: `ping` and stateless requests over
/// HTTPS. It ends with the connection that opened it.
#[napi]
pub struct RestSession {
    session: Arc<core::RestSession>,
    state: SharedState,
    closed: watch::Receiver<bool>,
    request_timeout: Option<Duration>,
}

impl RestSession {
    pub(crate) fn new(
        session: core::RestSession,
        state: SharedState,
        closed: watch::Receiver<bool>,
        request_timeout: Option<Duration>,
    ) -> Self {
        Self {
            session: Arc::new(session),
            state,
            closed,
            request_timeout,
        }
    }
}

#[napi]
impl RestSession {
    /// Absolute expiry of the REST session (unix nanoseconds).
    #[napi]
    pub fn expires_at_ns(&self) -> BigInt {
        BigInt::from(self.session.expires_at_ns())
    }

    /// The query-language major negotiated from the REST grant's announced
    /// range (#2618); stamped into every request body of this session.
    #[napi]
    pub fn query_version(&self) -> u32 {
        u32::from(self.session.query_version())
    }

    /// `GET /shamir/v1/ping` on the REST listener.
    #[napi(ts_return_type = "Promise<void>")]
    pub fn ping<'env>(&self, env: &'env Env) -> Result<PromiseRaw<'env, ()>> {
        let session = Arc::clone(&self.session);
        env.spawn_future(async move { session.ping().await.map_err(infra_error) })
    }

    /// Execute a numeric `BatchRequest` over `POST /shamir/v1/request`; the
    /// reply is that of `ShamirClient.execute`. A lost reply fails with
    /// `rest_unknown_outcome` and is never resent.
    #[napi]
    pub fn execute<'env>(
        &self,
        env: &'env Env,
        db: String,
        batch: Buffer,
    ) -> Result<PromiseRaw<'env, Buffer>> {
        let session = Arc::clone(&self.session);
        let state = Arc::clone(&self.state);
        let mut closed = self.closed.clone();
        let configured = self.request_timeout;
        let started = tokio::time::Instant::now();
        let batch = snapshot_bytes(&batch);
        env.spawn_future(async move {
            let request: core::BatchRequest = wire_decode(&batch)
                .map_err(|error| Error::from_reason(format!("invalid batch payload: {error}")))?;
            let plans = value_plans(&request);
            let timeout = core::batch_deadline(configured, &request);
            let deadline = timeout.map(|d| started + d);
            let lost = core::LostOutcome::of_batch(&request);
            let result: std::result::Result<core::BatchResponse, core::ClientError> =
                run_request(&state, &mut closed, deadline, timeout, lost, |client| {
                    Box::pin(async move { session.execute_as_built(client, &db, request).await })
                })
                .await?;
            match result {
                Ok(response) => encode_batch_reply(response, &plans)
                    .map(Buffer::from)
                    .map_err(|error| Error::from_reason(format!("encode response: {error}"))),
                Err(error) => error_reply(error),
            }
        })
    }

    /// One numeric `DbRequest` over `POST /shamir/v1/request`; the reply is
    /// that of `ShamirClient.request`. The listener serves stateless requests
    /// only. A lost reply is never resent.
    #[napi]
    pub fn request<'env>(&self, env: &'env Env, req: Buffer) -> Result<PromiseRaw<'env, Buffer>> {
        let session = Arc::clone(&self.session);
        let state = Arc::clone(&self.state);
        let mut closed = self.closed.clone();
        let configured = self.request_timeout;
        let started = tokio::time::Instant::now();
        let req = snapshot_bytes(&req);
        env.spawn_future(async move {
            // Sanctioned FFI boundary, strict numeric acceptor (FK1 §D).
            let request: DbRequest = wire_decode(&req)
                .map_err(|error| Error::from_reason(format!("invalid request payload: {error}")))?;
            let plans = match &request {
                DbRequest::Execute { batch, .. } => value_plans(batch),
                _ => Vec::new(),
            };
            let timeout = core::request_deadline(configured, &request);
            let deadline = timeout.map(|d| started + d);
            let lost = core::LostOutcome::of(&request);
            let result = run_request(&state, &mut closed, deadline, timeout, lost, |client| {
                Box::pin(async move { session.request(client, &request).await })
            })
            .await?;
            let mut response = match result {
                Ok(response) => response,
                Err(error) => return error_reply(error),
            };
            if let DbResponse::Batch { response: batch } = &mut response {
                resolve_batch_values(batch, &plans)
                    .map_err(|error| Error::from_reason(format!("encode response: {error}")))?;
            }
            encode_wire_buffer(&response, "encode response")
        })
    }
}
