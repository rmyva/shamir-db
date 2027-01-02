//! Requests beyond a batch, operator calls, login keys and what the server said
//! at authorization.

use std::time::Duration;

use napi::bindgen_prelude::*;
use napi_derive::napi;

use shamir_client as core;
use shamir_query_types::admin::activity::RequestExecId;
use shamir_query_types::admin::shape_stats::{ListShapeStatsReq, ResetShapeStatsReq};
use shamir_query_types::wire::codec::wire_decode;
use shamir_query_types::wire::{CursorId, DbRequest, DbResponse};

use super::ShamirClient;
use crate::execute::batch_reply::{resolve_batch_values, value_plans};
use crate::{
    encode_wire_buffer, error_reply, infra_error, run_request, snapshot_bytes, u64_argument,
    ClientFuture,
};

/// The server is changing its identity key.
#[napi(object)]
pub struct RotationHint {
    /// The previous server public identity key (32 bytes).
    pub previous_pub: Buffer,
    /// End of the overlap, unix nanoseconds.
    pub transition_until_ns: BigInt,
}

#[napi]
impl ShamirClient {
    /// Send one numeric `DbRequest`; resolves to the numeric `DbResponse`, a
    /// database refusal included. `changePassword` and `logout` change this
    /// client's state and have their own methods.
    #[napi]
    pub fn request<'env>(&self, env: &'env Env, req: Buffer) -> Result<PromiseRaw<'env, Buffer>> {
        let started = tokio::time::Instant::now();
        let (state, mut shutdown, _, _) = self.request_parts();
        let configured = self.configured_timeout();
        let req = snapshot_bytes(&req);
        env.spawn_future(async move {
            // Sanctioned FFI boundary, strict numeric acceptor (FK1 §D).
            let request: DbRequest = wire_decode(&req)
                .map_err(|error| Error::from_reason(format!("invalid request payload: {error}")))?;
            if matches!(
                request,
                DbRequest::ChangePasswordChallenge { .. }
                    | DbRequest::ChangePasswordVerify(_)
                    | DbRequest::Logout { .. }
            ) {
                return Err(Error::from_reason(
                    "use changePassword or logout for this request",
                ));
            }
            let plans = match &request {
                DbRequest::Execute { batch, .. } | DbRequest::TxExecute { batch, .. } => {
                    value_plans(batch)
                }
                _ => Vec::new(),
            };
            let timeout = core::request_deadline(configured, &request);
            let deadline = timeout.map(|d| started + d);
            let lost = core::LostOutcome::of(&request);
            let result = run_request(&state, &mut shutdown, deadline, timeout, lost, |client| {
                Box::pin(async move { client.send_request(&request).await })
            })
            .await?;
            let mut response = match result {
                Ok(response) => response,
                Err(error) => return error_reply(error),
            };
            if let DbResponse::Batch { response: batch } | DbResponse::TxBatch { response: batch } =
                &mut response
            {
                resolve_batch_values(batch, &plans)
                    .map_err(|error| Error::from_reason(format!("encode response: {error}")))?;
            }
            encode_wire_buffer(&response, "encode response")
        })
    }

    /// Grant or revoke superuser status on an existing SCRAM user; the client
    /// signs the request. Requires a superuser session.
    #[napi]
    pub fn set_superuser<'env>(
        &self,
        env: &'env Env,
        user: String,
        on: bool,
    ) -> Result<PromiseRaw<'env, Buffer>> {
        self.reply(env, core::LostOutcome::Unknown, move |client| {
            Box::pin(async move {
                let stored_user = client.set_superuser_stored_name(&user, on).await?;
                Ok::<_, core::ClientError>(DbResponse::SuperuserSet {
                    user: stored_user,
                    on,
                })
            })
        })
    }

    /// Hex HMAC tag of `canonical` under this session's key, which the server
    /// requires on destructive operations. The TS builders take the client as
    /// their signer.
    #[napi]
    pub fn hmac_tag_hex(&self, canonical: Buffer) -> Result<String> {
        self.with_client(|client| client.hmac_tag_hex(&canonical))
    }

    /// The bytes a new login key signs to complete its enrollment: this
    /// session's server identity, the account (`forUser`, else the own one),
    /// the key and the challenge.
    #[napi]
    pub fn auth_key_enrollment_transcript(
        &self,
        public_key: Buffer,
        challenge_id: String,
        nonce: Buffer,
        expires_at_ns: BigInt,
        for_user: Option<String>,
    ) -> Result<Buffer> {
        let public_key = <[u8; 32]>::try_from(&public_key[..])
            .map(core::UserPublicKey::from_bytes)
            .map_err(|_| Error::from_reason("publicKey must be 32 bytes"))?;
        let challenge = core::KeyEnrollmentChallenge {
            challenge_id,
            nonce: nonce.to_vec(),
            expires_at_ns: u64_argument(expires_at_ns, "expiresAtNs")?,
        };
        self.with_client(|client| {
            client.auth_key_enrollment_transcript(for_user.as_deref(), &public_key, &challenge)
        })?
        .map(Buffer::from)
        .map_err(infra_error)
    }

    /// The 16 bytes of a record id as rows spell it in `_id`.
    #[napi]
    pub fn record_id_bytes(&self, id: String) -> Result<Buffer> {
        id.parse::<core::RecordId>()
            .map(|id| Buffer::from(id.0.to_vec()))
            .map_err(|error| Error::from_reason(format!("invalid record id: {error}")))
    }

    /// Cancel a running batch by the id `ListActivity` shows. Resolves to the
    /// numeric `CancelOutcome` reply.
    #[napi]
    pub fn cancel_request<'env>(
        &self,
        env: &'env Env,
        db: String,
        request_exec_id: BigInt,
    ) -> Result<PromiseRaw<'env, Buffer>> {
        let id = RequestExecId(u64_argument(request_exec_id, "requestExecId")?);
        self.reply(env, core::LostOutcome::NothingApplied, move |client| {
            Box::pin(async move {
                let outcome = client.cancel_request(&db, id).await?;
                Ok::<_, core::ClientError>(DbResponse::CancelOutcome { outcome })
            })
        })
    }

    /// Cancel an open interactive transaction of any session.
    #[napi]
    pub fn cancel_tx<'env>(
        &self,
        env: &'env Env,
        db: String,
        tx_handle: BigInt,
    ) -> Result<PromiseRaw<'env, Buffer>> {
        let tx_handle = u64_argument(tx_handle, "txHandle")?;
        self.reply(env, core::LostOutcome::NothingApplied, move |client| {
            Box::pin(async move {
                let outcome = client.cancel_tx(&db, tx_handle).await?;
                Ok::<_, core::ClientError>(DbResponse::CancelOutcome { outcome })
            })
        })
    }

    /// Cancel a result cursor of another session.
    #[napi]
    pub fn cancel_cursor_admin<'env>(
        &self,
        env: &'env Env,
        db: String,
        cursor_id: BigInt,
    ) -> Result<PromiseRaw<'env, Buffer>> {
        let cursor_id = CursorId(u64_argument(cursor_id, "cursorId")?);
        self.reply(env, core::LostOutcome::NothingApplied, move |client| {
            Box::pin(async move {
                let outcome = client.cancel_cursor_admin(&db, cursor_id).await?;
                Ok::<_, core::ClientError>(DbResponse::CancelOutcome { outcome })
            })
        })
    }

    /// One page of the query-shape statistics of a repository.
    #[napi]
    pub fn list_shape_stats<'env>(
        &self,
        env: &'env Env,
        db: String,
        repo: String,
        limit: Option<u32>,
    ) -> Result<PromiseRaw<'env, Buffer>> {
        self.reply(env, core::LostOutcome::NothingApplied, move |client| {
            Box::pin(async move {
                let request = ListShapeStatsReq { repo, limit };
                let page = client.list_shape_stats(&db, request).await?;
                Ok::<_, core::ClientError>(DbResponse::ShapeStatsPage { page })
            })
        })
    }

    /// Wipe the query-shape statistics of a repository.
    #[napi]
    pub fn reset_shape_stats<'env>(
        &self,
        env: &'env Env,
        db: String,
        repo: String,
    ) -> Result<PromiseRaw<'env, Buffer>> {
        self.reply(env, core::LostOutcome::Unknown, move |client| {
            Box::pin(async move {
                let request = ResetShapeStatsReq { repo };
                client.reset_shape_stats(&db, request).await?;
                Ok::<_, core::ClientError>(DbResponse::ShapeStatsReset)
            })
        })
    }

    /// Query-language major negotiated at the connection: the highest major
    /// both this client and the server support.
    #[napi]
    pub fn server_query_version(&self) -> u32 {
        u32::from(self.server_query_version)
    }

    /// The server asks for a password change to upgrade the KDF.
    #[napi]
    pub fn kdf_upgrade_required(&self) -> bool {
        self.kdf_upgrade_required
    }

    /// The identity rotation the server announced at authorization, if any.
    #[napi]
    pub fn rotation_in_progress(&self) -> Option<RotationHint> {
        self.rotation
            .map(|(previous_pub, transition_until_ns)| RotationHint {
                previous_pub: Buffer::from(previous_pub.to_vec()),
                transition_until_ns: BigInt::from(transition_until_ns),
            })
    }

    /// How long the connection may send nothing before the client pings by
    /// itself (milliseconds); `null` or `0` switches it off. On by default, at
    /// three minutes. The pings never keep a Node process running.
    #[napi]
    pub fn set_keepalive(&self, quiet_ms: Option<u32>) -> Result<()> {
        let quiet = quiet_ms.map(|ms| Duration::from_millis(ms.into()));
        self.with_client(|client| client.set_keepalive(quiet))
    }

    /// The dictionaries the server delivered at authorization, as msgpack.
    #[napi]
    pub fn dictionary_snapshots(&self) -> Result<Buffer> {
        let snapshots = self.with_client(core::Client::dictionary_snapshots)?;
        encode_wire_buffer(&snapshots, "encode dictionaries")
    }
}

impl ShamirClient {
    /// A synchronous read of the live client.
    pub(super) fn with_client<T>(&self, read: impl FnOnce(&core::Client) -> T) -> Result<T> {
        let closed = || Error::from_reason("client closed");
        if *self.shutdown.borrow() {
            return Err(closed());
        }
        let guard = self.inner.try_read().map_err(|_| closed())?;
        guard.as_ref().map(read).ok_or_else(closed)
    }

    /// One core call answered with the numeric reply it stands for.
    fn reply<'env, F>(
        &self,
        env: &'env Env,
        lost: core::LostOutcome,
        operation: F,
    ) -> Result<PromiseRaw<'env, Buffer>>
    where
        F: for<'a> FnOnce(&'a core::Client) -> ClientFuture<'a, DbResponse> + Send + 'static,
    {
        let (state, mut shutdown, deadline, timeout) = self.request_parts();
        env.spawn_future(async move {
            match run_request(&state, &mut shutdown, deadline, timeout, lost, operation).await? {
                Ok(response) => encode_wire_buffer(&response, "encode response"),
                Err(error) => error_reply(error),
            }
        })
    }
}
