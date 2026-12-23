use std::sync::Arc;

use napi::bindgen_prelude::*;
use napi_derive::napi;

use shamir_client as core;
use shamir_query_types::wire::codec::wire_decode;
use shamir_query_types::wire::repl::ReplRequest;
use shamir_query_types::wire::{DbResponse, SessionsEnded};

use super::ShamirClient;
use crate::execute::batch_reply::{encode_batch_reply, value_plans};
use crate::secrets;
use crate::{
    encode_wire_buffer, error_reply, infra_error, request_timeout_error, run_request,
    snapshot_bytes, u64_argument,
};

/// The key choice of a password change; no default.
fn active_keys_choice(value: &str) -> Result<core::ActiveKeysChoice> {
    match value {
        "keep_active" => Ok(core::ActiveKeysChoice::KeepActive),
        "revoke_all" => Ok(core::ActiveKeysChoice::RevokeAll),
        _ => Err(Error::from_reason(
            "activeKeys must be 'keep_active' (the login keys stay usable) or 'revoke_all' \
             (every login key is revoked); there is no default",
        )),
    }
}

#[napi]
impl ShamirClient {
    /// Execute a numeric `BatchRequest` (field ids, op slots) against the
    /// named database. Resolves to a numeric `DbResponse`: `Batch` on success,
    /// `Error` on a database refusal. The JS wrapper turns names into ids and
    /// back.
    #[napi]
    pub fn execute<'env>(
        &self,
        env: &'env Env,
        db: String,
        batch: Buffer,
    ) -> Result<PromiseRaw<'env, Buffer>> {
        let started = tokio::time::Instant::now();
        let (state, mut shutdown, _, _) = self.request_parts();
        let configured = self.configured_timeout();
        // Owned snapshot before dispatch: JS may mutate the Buffer after
        // this call returns but before the worker reads it (067017c8).
        let batch = snapshot_bytes(&batch);
        env.spawn_future(async move {
            // Strict numeric acceptor: the FFI boundary admits the numeric
            // grammar only — no named decode, no sniff fallback (FK1 §D).
            let request: core::BatchRequest = wire_decode(&batch)
                .map_err(|error| Error::from_reason(format!("invalid batch payload: {error}")))?;
            let plans = value_plans(&request);
            let timeout = core::batch_deadline(configured, &request);
            let deadline = timeout.map(|d| started + d);
            let lost = core::LostOutcome::of_batch(&request);
            let result: std::result::Result<core::BatchResponse, core::ClientError> =
                run_request(&state, &mut shutdown, deadline, timeout, lost, |client| {
                    // The caller lowered the names, so it declares the
                    // dictionaries too.
                    Box::pin(async move { client.execute_as_built(&db, request).await })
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

    /// Privileged replication pull-API (REPLICATION §5). Takes the numeric
    /// bytes of a `ReplRequest`, resolves to those of a `ReplResponse`. The
    /// session must hold the `replicator` role (or be superuser).
    #[napi]
    pub fn repl<'env>(&self, env: &'env Env, req: Buffer) -> Result<PromiseRaw<'env, Buffer>> {
        let deadline = self.request_deadline();
        let timeout = self.default_timeout();
        // Owned snapshot before dispatch (067017c8): the caller's Buffer is
        // copied synchronously on the JS thread before the worker reads it.
        let req = snapshot_bytes(&req);
        let state = Arc::clone(&self.inner);
        let mut shutdown = self.shutdown.subscribe();
        env.spawn_future(async move {
            // Sanctioned FFI boundary: deserialize caller-supplied wire bytes,
            // rather than constructing a query in the binding. Strict numeric
            // acceptor — no named decode, no sniff fallback (FK1 §D).
            let request: ReplRequest = wire_decode(&req)
                .map_err(|error| Error::from_reason(format!("invalid repl payload: {error}")))?;
            let lost = core::LostOutcome::NothingApplied;
            let result = run_request(&state, &mut shutdown, deadline, timeout, lost, |client| {
                Box::pin(async move { client.repl(request).await })
            })
            .await?;
            match result {
                Ok(response) => encode_wire_buffer(&response, "encode repl response"),
                Err(error) => error_reply(error),
            }
        })
    }

    /// Create a new SCRAM-authenticatable user. Requires the current
    /// session to belong to a superuser. Returns the stable 16-byte
    /// `user_id` as a Buffer.
    #[napi]
    pub fn create_scram_user<'env>(
        &self,
        env: &'env Env,
        name: String,
        password: String,
        roles: Vec<String>,
    ) -> Result<PromiseRaw<'env, Buffer>> {
        let password = secrets::protect(password);
        let deadline = self.request_deadline();
        let timeout = self.default_timeout();
        let state = Arc::clone(&self.inner);
        let mut shutdown = self.shutdown.subscribe();
        env.spawn_future(async move {
            let lost = core::LostOutcome::Unknown;
            let result = run_request(&state, &mut shutdown, deadline, timeout, lost, |client| {
                Box::pin(async move { client.create_scram_user(&name, password, roles).await })
            })
            .await?;
            match result {
                Ok(user_id) => Ok(Buffer::from(user_id)),
                Err(error) => error_reply(error),
            }
        })
    }

    /// Grant or revoke the `replicator` role on an existing SCRAM user via
    /// the dedicated `SetReplicator` wire op (the `replicator` pseudo-role is
    /// reserved — it cannot be attached through `create_scram_user`'s generic
    /// `roles` array). Requires the current session to belong to a superuser.
    ///
    /// Domain-level DB errors (e.g. `permission_denied`, `hmac_required`,
    /// `not_found`) surface through the same `DbResponse::Error`-marker
    /// convention as `create_scram_user` / `repl` — the JS wrapper decodes the
    /// returned `Buffer` and throws a typed `ShamirDbError`.
    #[napi]
    pub fn set_replicator<'env>(
        &self,
        env: &'env Env,
        user: String,
        on: bool,
    ) -> Result<PromiseRaw<'env, Buffer>> {
        let deadline = self.request_deadline();
        let timeout = self.default_timeout();
        let user_for_echo = user.clone();
        let state = Arc::clone(&self.inner);
        let mut shutdown = self.shutdown.subscribe();
        env.spawn_future(async move {
            let lost = core::LostOutcome::Unknown;
            let result = run_request(&state, &mut shutdown, deadline, timeout, lost, |client| {
                Box::pin(async move { client.set_replicator(&user, on).await })
            })
            .await?;
            match result {
                Ok(()) => {
                    let resp = DbResponse::ReplicatorSet {
                        user: user_for_echo,
                        on,
                    };
                    let bytes = encode_wire_buffer(&resp, "encode set_replicator response")?;
                    Ok(bytes)
                }
                Err(error) => error_reply(error),
            }
        })
    }

    /// Change the password of this session's account. `activeKeys` is
    /// `'keep_active'` (the login keys stay usable) or `'revoke_all'` (every
    /// login key is revoked); there is no default. On success the server has
    /// ended every session of the account, this one included: log in again
    /// with the new password. JavaScript strings cannot be wiped; only the
    /// native copies are.
    #[napi]
    pub fn change_password<'env>(
        &self,
        env: &'env Env,
        old_password: String,
        new_password: String,
        active_keys: String,
    ) -> Result<PromiseRaw<'env, Buffer>> {
        let old_password = secrets::protect(old_password.into_bytes());
        let new_password = secrets::protect(new_password.into_bytes());
        // Refused here, before anything is sent.
        let active_keys = active_keys_choice(&active_keys)?;
        let deadline = self.request_deadline();
        let timeout = self.default_timeout();
        let state = Arc::clone(&self.inner);
        let mut shutdown = self.shutdown.subscribe();
        env.spawn_future(async move {
            let lost = core::LostOutcome::Unknown;
            let result = run_request(&state, &mut shutdown, deadline, timeout, lost, |client| {
                Box::pin(async move {
                    client
                        .change_password(old_password, new_password, active_keys)
                        .await
                })
            })
            .await?;
            match result {
                Ok(()) => encode_wire_buffer(
                    &DbResponse::ChangePasswordOk,
                    "encode change_password response",
                ),
                Err(error) => error_reply(error),
            }
        })
    }

    /// End this session on the server (with `otherSessions` every other
    /// session of the account too), then forget it: the native client with
    /// its holder key and session secrets is dropped, even when the server
    /// does not confirm. The connection is closed. Resolves to the numeric
    /// `SessionsEnded` reply.
    #[napi]
    pub fn logout<'env>(
        &mut self,
        env: &'env Env,
        other_sessions: bool,
    ) -> Result<PromiseRaw<'env, Buffer>> {
        let deadline = self.request_deadline();
        self.shutdown.send_replace(true);
        self.session_id.clear();
        let timeout = self.default_timeout();
        let state = Arc::clone(&self.inner);
        env.spawn_future(async move {
            let ending = async move {
                let client = { state.write().await.take() };
                match client {
                    Some(client) => client.logout(other_sessions).await.map(Some),
                    None => Ok(None),
                }
            };
            match core::bound_until(deadline, ending).await {
                Ok(Some(Ok(Some(count)))) => encode_sessions_ended(count),
                Ok(Some(Ok(None))) => Err(Error::from_reason("client closed")),
                Ok(Some(Err(error))) => error_reply(error),
                Ok(None) => Err(request_timeout_error(timeout, core::LostOutcome::Unknown)),
                Err(error) => Err(infra_error(error)),
            }
        })
    }

    /// End the sessions of `user`: all of them, or with `session` the one that
    /// `ListActivity` shows with that `session_handle`. Requires a superuser
    /// session. Resolves to the numeric `SessionsEnded` reply.
    #[napi]
    pub fn kick_sessions<'env>(
        &self,
        env: &'env Env,
        user: String,
        session: Option<BigInt>,
    ) -> Result<PromiseRaw<'env, Buffer>> {
        let session = session
            .map(|handle| u64_argument(handle, "session"))
            .transpose()?;
        let (state, mut shutdown, deadline, timeout) = self.request_parts();
        env.spawn_future(async move {
            let lost = core::LostOutcome::Unknown;
            let result = run_request(&state, &mut shutdown, deadline, timeout, lost, |client| {
                Box::pin(async move { client.kick_sessions(&user, session).await })
            })
            .await?;
            match result {
                Ok(count) => encode_sessions_ended(count),
                Err(error) => error_reply(error),
            }
        })
    }

    /// End this session, which gives its place back, and close. A client that
    /// reconnected only closes: the successor carries the session. Idempotent:
    /// a second call is a no-op.
    #[napi(ts_return_type = "Promise<void>")]
    pub fn close<'env>(&mut self, env: &'env Env) -> Result<PromiseRaw<'env, ()>> {
        self.shut(env, true)
    }

    /// Close the connection only: the session stays on the server until its
    /// own limits end it and counts against the account meanwhile.
    #[napi(ts_return_type = "Promise<void>")]
    pub fn disconnect<'env>(&mut self, env: &'env Env) -> Result<PromiseRaw<'env, ()>> {
        self.shut(env, false)
    }
}

impl ShamirClient {
    fn shut<'env>(&mut self, env: &'env Env, end: bool) -> Result<PromiseRaw<'env, ()>> {
        let deadline = self.request_deadline();
        self.shutdown.send_replace(true);
        self.session_id.clear();
        let timeout = self.default_timeout();
        let state = Arc::clone(&self.inner);
        env.spawn_future(async move {
            let closing = async move {
                let client = { state.write().await.take() };
                match client {
                    Some(client) if end => client.close().await,
                    Some(client) => client.disconnect().await,
                    None => {}
                }
                Ok::<(), core::ClientError>(())
            };
            match core::bound_until(deadline, closing).await {
                Ok(Some(Ok(()))) => Ok(()),
                Ok(Some(Err(error))) => Err(infra_error(error)),
                Ok(None) => Err(request_timeout_error(
                    timeout,
                    core::LostOutcome::NothingApplied,
                )),
                Err(error) => Err(infra_error(error)),
            }
        })
    }
}

fn encode_sessions_ended(count: u32) -> Result<Buffer> {
    encode_wire_buffer(
        &DbResponse::SessionsEnded(SessionsEnded { count }),
        "encode sessions_ended response",
    )
}
