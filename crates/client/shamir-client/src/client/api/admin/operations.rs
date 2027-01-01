use std::sync::atomic::Ordering;

use zeroize::Zeroizing;

use shamir_connect::common::credential::{build_auth_key_enrollment_transcript, UserPublicKey};
use shamir_connect::common::username::NormalizedUsername;
use shamir_query_builder::ddl;
use shamir_query_types::admin::observe::{
    ReadAuditReply, ReadAuditReq, ReadLogReply, ReadLogReq, ServerMetricsReply, ServerMetricsReq,
};
use shamir_query_types::admin::JournalHoldInfo;
use shamir_query_types::batch::{BatchOp, BatchResponse};
use shamir_query_types::read::receipts::{
    BackupReceiptDto, CancelBackupReceipt, StartBackupReceipt, StatusBackupReceipt, TypedReplyDto,
};
use shamir_query_types::read::OpSlot;
use shamir_query_types::wire::{DbRequest, DbResponse};

use crate::client::api::codec::{typed_reply_record, typed_reply_tag};
use crate::client::Client;
use crate::error::ClientError;

impl Client {
    /// Create a SCRAM-authenticatable user. Requires the current
    /// session to be a superuser (server enforces). Returns the
    /// stable 16-byte `user_id`.
    ///
    /// The HMAC confirmation tag required by the server (task #604) is
    /// computed automatically from `self.internal_identity` — callers don't need
    /// to know about the HMAC plumbing.
    pub async fn create_scram_user(
        &self,
        name: &str,
        password: Zeroizing<String>,
        roles: Vec<String>,
    ) -> Result<Vec<u8>, ClientError> {
        let mut req = DbRequest::CreateScramUser {
            name: name.to_string(),
            password: password.as_str().to_owned().into(),
            roles,
            hmac: None,
        };
        let tag = self.request_tag(&req)?;
        if let DbRequest::CreateScramUser { hmac, .. } = &mut req {
            *hmac = Some(tag);
        }
        let result = self.roundtrip(&req).await;
        // Wipe the cleartext password copy placed into the request
        // immediately after the roundtrip, rather than waiting for `req`'s
        // natural end-of-function drop. (The caller's `password` is
        // `Zeroizing` and wipes on its own drop.) `SecretString` already
        // zeroizes its buffer on `Drop` under the `crypto` feature, so
        // dropping `req` here achieves the same "wipe ASAP" intent that the
        // old manual `password.zeroize()` field-reach used to.
        drop(req);
        match result? {
            DbResponse::UserCreated { user_id, .. } => Ok(user_id),
            other => Err(ClientError::Protocol(format!(
                "expected UserCreated, got {other:?}"
            ))),
        }
    }

    /// Grant or revoke superuser status on an existing SCRAM user.
    ///
    /// Requires a superuser session; the confirmation tag is computed from the
    /// session key. The server refuses to revoke the last superuser and ends
    /// the target's sessions.
    pub async fn set_superuser(&self, user: &str, on: bool) -> Result<(), ClientError> {
        self.set_superuser_stored_name(user, on).await.map(drop)
    }

    /// Like [`Self::set_superuser`], returning the exact stored account name
    /// reported by the server after its exact-first/normalized lookup.
    pub async fn set_superuser_stored_name(
        &self,
        user: &str,
        on: bool,
    ) -> Result<String, ClientError> {
        let mut req = DbRequest::SetSuperuser {
            user: user.to_string(),
            on,
            hmac: None,
        };
        let tag = self.request_tag(&req)?;
        if let DbRequest::SetSuperuser { hmac, .. } = &mut req {
            *hmac = Some(tag);
        }
        match self.roundtrip(&req).await? {
            DbResponse::SuperuserSet { user, .. } => Ok(user),
            other => Err(ClientError::Protocol(format!(
                "expected SuperuserSet, got {other:?}"
            ))),
        }
    }

    /// Grant or revoke the `replicator` role on an existing SCRAM user
    /// (task #921). The `replicator` pseudo-role is reserved — it cannot be
    /// attached through [`create_scram_user`]'s generic `roles` array; the
    /// server explicitly rejects it there and requires this dedicated
    /// [`DbRequest::SetReplicator`] wire op instead (mirrors
    /// `SetSuperuser`'s shape and unconditional-HMAC gate exactly).
    ///
    /// Requires the current session to belong to a superuser (server enforces,
    /// checked before the HMAC gate). The confirmation tag is computed from
    /// `self.internal_identity` — callers don't need to know about the HMAC plumbing.
    pub async fn set_replicator(&self, user: &str, on: bool) -> Result<(), ClientError> {
        self.set_replicator_stored_name(user, on).await.map(drop)
    }

    /// Like [`Self::set_replicator`], returning the exact stored account name
    /// reported by the server after its exact-first/normalized lookup.
    pub async fn set_replicator_stored_name(
        &self,
        user: &str,
        on: bool,
    ) -> Result<String, ClientError> {
        let mut req = DbRequest::SetReplicator {
            user: user.to_string(),
            on,
            hmac: None,
        };
        let tag = self.request_tag(&req)?;
        if let DbRequest::SetReplicator { hmac, .. } = &mut req {
            *hmac = Some(tag);
        }
        match self.roundtrip(&req).await? {
            DbResponse::ReplicatorSet { user, .. } => Ok(user),
            other => Err(ClientError::Protocol(format!(
                "expected ReplicatorSet, got {other:?}"
            ))),
        }
    }
}

impl Client {
    /// Read-only operator status observation (admin-shell PR3, P1).
    ///
    /// Named `operator_status`: `Client::status` is already taken by the
    /// schema-migration status read (`receipts/schema_migration/status.rs`)
    /// and two inherent impls cannot repeat a method name.
    ///
    /// The snapshot carries what the server observed at boot plus live
    /// telemetry; the replication gap is a merged, non-authoritative
    /// aggregate (`gap_versions_merged`) and the per-repository age is
    /// always `unknown`.
    pub async fn operator_status(
        &self,
    ) -> Result<shamir_query_types::wire::db_message::OperatorStatus, ClientError> {
        let req = shamir_query_builder::wire::admin::status();
        match self.roundtrip(&req).await? {
            DbResponse::Status { status } => Ok(status),
            _ => Err(ClientError::Protocol("expected Status response".into())),
        }
    }
}

impl Client {
    /// Start a node-local online backup (reply id 27, op-kind 0). `to` is
    /// the backup destination path; the server remains authoritative for
    /// authorization and path validation.
    pub async fn start_backup(
        &self,
        db: &str,
        to: &str,
    ) -> Result<StartBackupReceipt, ClientError> {
        let (response, slot) = self
            .execute_single_typed_op(db, "start_backup", ddl::start_backup(to))
            .await?;
        match decode_backup_receipt(&response, slot, "start_backup")? {
            BackupReceiptDto::Start(receipt) => Ok(receipt),
            other => Err(ClientError::Protocol(format!(
                "start_backup: expected Start receipt (op-kind 0), got {}",
                backup_receipt_kind(&other)
            ))),
        }
    }

    /// Snapshot the running or last finished backup run (reply id 27,
    /// op-kind 1).
    pub async fn backup_status(&self, db: &str) -> Result<StatusBackupReceipt, ClientError> {
        let (response, slot) = self
            .execute_single_typed_op(db, "backup_status", ddl::backup_status())
            .await?;
        match decode_backup_receipt(&response, slot, "backup_status")? {
            BackupReceiptDto::Status(receipt) => Ok(*receipt),
            other => Err(ClientError::Protocol(format!(
                "backup_status: expected Status receipt (op-kind 1), got {}",
                backup_receipt_kind(&other)
            ))),
        }
    }

    /// Request cancellation of the running backup (reply id 27, op-kind 2).
    pub async fn cancel_backup(&self, db: &str) -> Result<CancelBackupReceipt, ClientError> {
        let (response, slot) = self
            .execute_single_typed_op(db, "cancel_backup", ddl::cancel_backup())
            .await?;
        match decode_backup_receipt(&response, slot, "cancel_backup")? {
            BackupReceiptDto::Cancel(receipt) => Ok(receipt),
            other => Err(ClientError::Protocol(format!(
                "cancel_backup: expected Cancel receipt (op-kind 2), got {}",
                backup_receipt_kind(&other)
            ))),
        }
    }
}

impl Client {
    /// The journal holds of `repo`, which keep the history a replica's first
    /// load still needs. Requires a superuser session.
    pub async fn list_journal_holds(
        &self,
        db: &str,
        repo: &str,
    ) -> Result<Vec<JournalHoldInfo>, ClientError> {
        let (response, slot) = self
            .execute_single_typed_op(db, "list_journal_holds", ddl::list_journal_holds(repo))
            .await?;
        response
            .results
            .get(&slot)
            .and_then(|result| result.records.first())
            .and_then(JournalHoldInfo::from_reply)
            .ok_or_else(|| {
                ClientError::Protocol("list_journal_holds: expected the hold rows".into())
            })
    }

    /// Cancel journal hold `id`, as listed. Requires a superuser session; a
    /// server with no such hold answers `not_found`.
    pub async fn cancel_journal_hold(
        &self,
        db: &str,
        repo: &str,
        id: &str,
    ) -> Result<(), ClientError> {
        let op = ddl::cancel_journal_hold(repo, id);
        self.execute_single_typed_op(db, "cancel_journal_hold", op)
            .await?;
        Ok(())
    }
}

/// Decode the reply id 27 typed record at `slot`.
fn decode_backup_receipt(
    response: &BatchResponse,
    slot: OpSlot,
    alias: &str,
) -> Result<BackupReceiptDto, ClientError> {
    match typed_reply_record(response, slot, alias)? {
        TypedReplyDto::BackupReceipt(receipt) => Ok(receipt.clone()),
        other => Err(ClientError::Protocol(format!(
            "{alias}: expected reply record 27 (BackupReceipt), got typed reply {}",
            typed_reply_tag(other)
        ))),
    }
}

/// Name the backup op-kind that arrived (diagnostics for refusals).
fn backup_receipt_kind(receipt: &BackupReceiptDto) -> &'static str {
    match receipt {
        BackupReceiptDto::Start(_) => "Start (op-kind 0)",
        BackupReceiptDto::Status(_) => "Status (op-kind 1)",
        BackupReceiptDto::Cancel(_) => "Cancel (op-kind 2)",
    }
}

impl Client {
    /// End this session on the server, then drop everything this client holds
    /// about it (handle, holder key, session secrets) and close the
    /// connection. With `other_sessions` every other session of the same user
    /// ends too. Returns how many sessions the server ended. The local
    /// material is dropped even when the request fails: an error means the
    /// server did not confirm the logout.
    pub async fn logout(self, other_sessions: bool) -> Result<u32, ClientError> {
        let req = shamir_query_builder::wire::admin::logout(other_sessions);
        // Exported states of this session are refused from here on.
        self.ended.store(true, Ordering::Release);
        self.state.begin_close();
        let reply = self.roundtrip(&req).await;
        self.disconnect().await;
        sessions_ended(reply?)
    }

    /// End the sessions of `user`: all of them, or with `session` only the one
    /// that `ListActivity` shows with that `session_handle`. Requires a
    /// superuser session; the confirmation tag is computed from the session
    /// key. A session that lost its connection is not listed and is ended by
    /// the all-sessions form.
    pub async fn kick_sessions(
        &self,
        user: &str,
        session: Option<u64>,
    ) -> Result<u32, ClientError> {
        let mut builder = shamir_query_builder::wire::admin::kick_sessions(user);
        if let Some(handle) = session {
            builder = builder.session(handle);
        }
        let mut req = builder.build();
        let tag = self.request_tag(&req)?;
        if let DbRequest::KickSessions { hmac, .. } = &mut req {
            *hmac = Some(tag);
        }
        sessions_ended(self.roundtrip(&req).await?)
    }
}

/// The count out of a `SessionsEnded` reply.
fn sessions_ended(response: DbResponse) -> Result<u32, ClientError> {
    match response {
        DbResponse::SessionsEnded(ended) => Ok(ended.count),
        other => Err(ClientError::Protocol(format!(
            "expected SessionsEnded, got {other:?}"
        ))),
    }
}

/// Enrollment challenge returned by [`Client::begin_auth_key_enrollment`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyEnrollmentChallenge {
    /// Identifier of the pending enrollment challenge.
    pub challenge_id: String,
    /// Fresh bytes covered by the enrollment transcript, never signed alone.
    pub nonce: Vec<u8>,
    /// Expiry timestamp in Unix nanoseconds.
    pub expires_at_ns: u64,
}

impl Client {
    /// List the authentication keys administerable by this session (reply to
    /// `ListAuthKeys`, id 28). Pass `for_user` to scope a superuser-class
    /// session's listing to one target username.
    pub async fn list_auth_keys(
        &self,
        for_user: Option<&str>,
    ) -> Result<Vec<shamir_query_types::wire::AuthKeyView>, ClientError> {
        let mut builder = shamir_query_builder::wire::admin::auth_key::list_auth_keys();
        if let Some(user) = for_user {
            builder = builder.for_user(user);
        }
        match self.roundtrip(&builder.build()).await? {
            DbResponse::AuthKeysListed { keys, .. } => Ok(keys),
            other => Err(ClientError::Protocol(format!(
                "expected AuthKeysListed, got {other:?}"
            ))),
        }
    }

    /// Begin enrolling a new authentication key: the server replies with a
    /// challenge. Sign [`Client::auth_key_enrollment_transcript`] with
    /// `credential`'s private key and submit it via [`Client::add_auth_key`].
    pub async fn begin_auth_key_enrollment(
        &self,
        for_user: Option<&str>,
        credential: &crate::client::handshake::CredentialKey,
        label: &str,
    ) -> Result<KeyEnrollmentChallenge, ClientError> {
        let mut builder = shamir_query_builder::wire::admin::auth_key::begin_auth_key_enrollment(
            shamir_query_types::wire::AuthKeyAlgorithm::Ed25519,
            credential.public_key().as_bytes().to_vec(),
            label,
        );
        if let Some(user) = for_user {
            builder = builder.for_user(user);
        }
        match self.roundtrip(&builder.build()).await? {
            DbResponse::AuthKeyEnrollmentChallenge {
                challenge_id,
                nonce,
                expires_at_ns,
                ..
            } => Ok(KeyEnrollmentChallenge {
                challenge_id,
                nonce,
                expires_at_ns,
            }),
            other => Err(ClientError::Protocol(format!(
                "expected AuthKeyEnrollmentChallenge, got {other:?}"
            ))),
        }
    }

    /// The bytes the key being enrolled signs: this session's server identity,
    /// the target account (`for_user`, else the account of the primary login,
    /// which a reconnect keeps), the key fingerprint and the challenge. Refuses
    /// a nonce that is not 32 bytes: a server cannot get an arbitrary message
    /// signed.
    pub fn auth_key_enrollment_transcript(
        &self,
        for_user: Option<&str>,
        public_key: &UserPublicKey,
        challenge: &KeyEnrollmentChallenge,
    ) -> Result<Vec<u8>, ClientError> {
        let account = match for_user {
            Some(user) => NormalizedUsername::from_raw(user)
                .map_err(|e| ClientError::InvalidUsername(e.to_string()))?
                .as_str()
                .to_owned(),
            None => self.account.clone().ok_or_else(|| {
                ClientError::InvalidUsername(
                    "this client has no account name: pass for_user".into(),
                )
            })?,
        };
        let nonce = <&[u8; 32]>::try_from(challenge.nonce.as_slice()).map_err(|_| {
            ClientError::Protocol("enrollment challenge nonce must be 32 bytes".into())
        })?;
        Ok(build_auth_key_enrollment_transcript(
            &self.pinned_hash,
            &account,
            public_key,
            &challenge.challenge_id,
            nonce,
            challenge.expires_at_ns,
        ))
    }

    /// Complete an enrollment started by [`Client::begin_auth_key_enrollment`]
    /// by submitting the transcript signature.
    pub async fn add_auth_key(
        &self,
        for_user: Option<&str>,
        challenge_id: &str,
        credential: &crate::client::handshake::CredentialKey,
        signature: Vec<u8>,
    ) -> Result<shamir_query_types::wire::AuthKeyView, ClientError> {
        let mut builder = shamir_query_builder::wire::admin::auth_key::add_auth_key(
            challenge_id,
            credential.public_key().as_bytes().to_vec(),
            signature,
        );
        if let Some(user) = for_user {
            builder = builder.for_user(user);
        }
        match self.roundtrip(&builder.build()).await? {
            DbResponse::AuthKeyAdded { key, .. } => Ok(key),
            other => Err(ClientError::Protocol(format!(
                "expected AuthKeyAdded, got {other:?}"
            ))),
        }
    }

    /// Revoke an authentication key by its identifier.
    pub async fn revoke_auth_key(
        &self,
        for_user: Option<&str>,
        kid: &str,
    ) -> Result<String, ClientError> {
        let mut builder = shamir_query_builder::wire::admin::auth_key::revoke_auth_key(kid);
        if let Some(user) = for_user {
            builder = builder.for_user(user);
        }
        match self.roundtrip(&builder.build()).await? {
            DbResponse::AuthKeyRevoked { kid, .. } => Ok(kid),
            other => Err(ClientError::Protocol(format!(
                "expected AuthKeyRevoked, got {other:?}"
            ))),
        }
    }
}

/// Reads of the server itself: each is the only operation of its batch and has a
/// reply of its own, not a batch reply. All three need a superuser.
impl Client {
    /// Read lines of the server log, from memory or from the log file. To follow
    /// the log, send the continuation of each reply with the next request.
    pub async fn read_log(
        &self,
        db: &str,
        request: ReadLogReq,
    ) -> Result<ReadLogReply, ClientError> {
        let op = shamir_query_builder::read_log(request);
        match self.sole_operation(db, "read_log", op).await? {
            DbResponse::ReadLog(reply) => Ok(reply),
            _ => Err(ClientError::Protocol("expected ReadLog response".into())),
        }
    }

    /// Read records of the audit log, newest first. The server writes a record
    /// about every such request.
    pub async fn read_audit(
        &self,
        db: &str,
        request: ReadAuditReq,
    ) -> Result<ReadAuditReply, ClientError> {
        let op = shamir_query_builder::read_audit(request);
        match self.sole_operation(db, "read_audit", op).await? {
            DbResponse::ReadAudit(reply) => Ok(reply),
            _ => Err(ClientError::Protocol("expected ReadAudit response".into())),
        }
    }

    /// Read the current metrics of the server as typed samples.
    pub async fn server_metrics(
        &self,
        db: &str,
        request: ServerMetricsReq,
    ) -> Result<ServerMetricsReply, ClientError> {
        let op = shamir_query_builder::server_metrics(request);
        match self.sole_operation(db, "server_metrics", op).await? {
            DbResponse::ServerMetrics(reply) => Ok(reply),
            _ => Err(ClientError::Protocol(
                "expected ServerMetrics response".into(),
            )),
        }
    }

    /// The reply to `op` as the only operation of a nontransactional batch.
    async fn sole_operation(
        &self,
        db: &str,
        alias: &str,
        op: BatchOp,
    ) -> Result<DbResponse, ClientError> {
        let mut batch = shamir_query_builder::batch::Batch::new();
        batch.op(alias, op);
        let batch = batch
            .try_build()
            .map_err(crate::error::client_batch_error)?;
        self.roundtrip(&DbRequest::Execute {
            query_version: u32::from(self.server_query_version()),
            db: db.to_string(),
            batch,
        })
        .await
    }
}
