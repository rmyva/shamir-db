use std::sync::Arc;

use shamir_connect::common::kdf_params::KdfParams;
use shamir_connect::common::time::UnixNanos;
use shamir_connect::common::types::limits;
use shamir_connect::common::types::TransportKind;
use shamir_connect::server::admin::{ActiveKeys, UserDirectory};
use shamir_connect::server::audit_chain::AuditChainWriter;
use shamir_connect::server::changepw::{
    start_change_password_challenge, verify_change_password_request_with_sid, ChangePwRequest,
};
use shamir_connect::server::session::Session;
use shamir_db::engine::table::writer_drain_barrier::WriterDrainGuard;
use shamir_db::query::batch::{BatchOp, BatchRequest};
use shamir_db::ShamirDb;
use shamir_query_types::auth::SecretString;
use shamir_query_types::batch::BatchTreeVisitor;
use shamir_query_types::hmac as canon;
use shamir_query_types::wire::ActiveKeysChoice;
use shamir_server_security::background::JobKind;

use crate::tables_registry::TablesRegistry;
use crate::user_directory::FjallUserDirectory;
use shamir_server_security::user_directory::{
    derive_scram_record_gated, ScramDerivationError, ScramDerivationGate,
};

use crate::db_handler::handler::{session_actor, DbResponse};
use crate::engine::db_handler::activity::server_busy_response;

/// Optional admin glue — supplied by the boot path so admin ops that
/// require server-side state (the SCRAM user directory + KDF cost
/// parameters + the wire-tables persistence registry) can run. Tests
/// that don't need any of these omit it via `ShamirDbHandler::new`.
#[derive(Clone)]
pub struct AdminGlue {
    /// Directory that stores SCRAM-authenticatable users.
    pub user_dir: Arc<FjallUserDirectory>,
    /// KDF defaults applied to newly created users so they can log in
    /// against the same listener policy.
    pub kdf: KdfParams,
    /// Tracks tables created/dropped over the wire so the boot path can
    /// re-register them on restart. `None` means "don't persist table
    /// changes" — fine for in-memory test setups, wrong for production.
    pub tables_registry: Option<Arc<TablesRegistry>>,
    /// Boot's single `ScramDerivationGate` over the boot `Argon2Semaphore`.
    pub derivation_gate: Arc<ScramDerivationGate>,
}

/// Create a SCRAM-authenticatable user. Server-side Argon2id is CPU-bound
/// and is delegated to `tokio::task::spawn_blocking` so the runtime worker
/// remains free during derivation. Directory writes are delegated there too,
/// as one tracked continuation so account insertion and role attachment stay
/// together if the caller is cancelled.
///
/// Authorization + HMAC gate (in this order, mirroring `set_superuser`'s
/// pattern, task #604):
///   1. Caller must hold an already-superuser session (`permission_denied`
///      otherwise; checked FIRST, before the HMAC gate, so a missing/wrong
///      hmac on a non-superuser session still returns `permission_denied`).
///   2. The op must carry a hex HMAC-SHA256 tag over
///      [`shamir_query_types::hmac::canonical_db_request`] keyed by
///      the session's HMAC key (`hmac_required` if missing, `hmac_mismatch`
///      if wrong). Same "did-you-mean-it" mechanism as `SetSuperuser` and
///      destructive `BatchOp`s — inlined here (NOT routed through
///      `check_destructive_hmacs`) because `CreateScramUser` is a top-level
///      `DbRequest`, not a `BatchOp` inside a batch.
///   3. Handler must be built with `AdminGlue` (`not_supported` otherwise).
pub(crate) async fn create_scram_user(
    admin: Option<&AdminGlue>,
    session: &Session,
    maintenance: Option<WriterDrainGuard>,
    name: String,
    password: SecretString,
    roles: Vec<String>,
    hmac_and_canonical: (Option<String>, Option<Vec<u8>>),
) -> DbResponse {
    // 1. Permission gate FIRST (mirrors `set_superuser`'s ordering — a
    //    non-superuser session gets `permission_denied` regardless of the
    //    hmac field's presence/validity).
    if !session.permissions.is_superuser {
        return crate::db_handler::db_error_response(
            "permission_denied",
            "create_scram_user requires superuser",
        );
    }

    // 2. Inline HMAC gate (this op is NOT a BatchOp, so it bypasses
    //    `check_destructive_hmacs`).
    let (hmac, request_canonical) = hmac_and_canonical;
    let Some(canonical) = request_canonical else {
        return crate::db_handler::db_error_response(
            "hmac_required",
            "missing canonical encoding for required request",
        );
    };
    let Some(tag) = hmac.as_ref() else {
        return crate::db_handler::db_error_response(
            "hmac_required",
            "create_scram_user missing `hmac` field",
        );
    };
    if !canon::verify_tag_hex(&session.hmac_key(), &canonical, tag) {
        return crate::db_handler::db_error_response(
            "hmac_mismatch",
            "create_scram_user `hmac` does not match canonical input",
        );
    }

    // 2b. PRECIS-normalize the username the same way the login path does
    //     (`NormalizedUsername::from_raw` in `handshake.rs`) so two
    //     visually-identical-but-byte-distinct usernames (e.g. Latin vs.
    //     Cyrillic "a") can't be created as two separate accounts here while
    //     login collapses them into one — task #605.
    let normalized_name =
        match shamir_connect::common::username::NormalizedUsername::from_raw(&name) {
            Ok(n) => n,
            Err(_) => {
                return crate::db_handler::db_error_response(
                    "invalid_username",
                    format!(
                        "username '{name}' is not a valid PRECIS UsernameCaseMapped identifier"
                    ),
                );
            }
        };
    let name = normalized_name.as_str().to_string();

    // 3. AdminGlue unwrap.
    let admin = match admin {
        Some(a) => a,
        None => {
            return crate::db_handler::db_error_response(
                "not_supported",
                "handler built without AdminGlue (no user_dir)",
            )
        }
    };

    // Reject the reserved "superuser" role BEFORE persisting anything —
    // `update_roles` enforces the same check (task #557), but checking it
    // here too avoids leaving a durably-persisted, roleless orphan account
    // behind a reported failure (the insert below cannot be rolled back
    // once committed).
    if roles.iter().any(|r| r == "superuser") {
        return crate::db_handler::db_error_response(
            "query",
            "\"superuser\" is a reserved role name — use SetSuperuser to grant/revoke \
                      superuser status",
        );
    }

    // Reveal the cleartext only at this last-possible moment — immediately
    // consumed by `derive_scram_record`, which itself moves it into a
    // zeroizing buffer right away. `Zeroizing` wipes on Drop, so we don't
    // need an explicit `.zeroize()` call — both the success and error
    // paths drop `pw_buf` before returning.
    let record = match derive_scram_record_gated(
        password.reveal().to_owned(),
        admin.kdf,
        admin.derivation_gate.clone(),
    )
    .await
    {
        Ok(r) => r,
        Err(ScramDerivationError::Busy) => {
            return crate::db_handler::db_error_response(
                "server_busy",
                ScramDerivationError::Busy.to_string(),
            );
        }
        Err(ScramDerivationError::Failed(msg)) => {
            return crate::db_handler::db_error_response("query", msg);
        }
    };

    // The insert and optional role attachment are one detached continuation:
    // both directory writes stay off the async worker and a cancelled caller
    // cannot leave the newly-created account without its requested roles.
    let user_dir = Arc::clone(&admin.user_dir);
    let write_name = name.clone();
    let Some(job) = user_dir
        .background_jobs()
        .try_start(JobKind::DirectoryWrite)
    else {
        return server_busy_response();
    };
    let written = tokio::task::spawn_blocking(job.cover_blocking(move || {
        let _maintenance = maintenance;
        let user_id = match user_dir.insert(write_name.clone(), record) {
            Ok(id) => id,
            Err(e) => return Err((e.to_string(), false)),
        };
        if !roles.is_empty() {
            // now_ns=0 means "don't bump session validity epoch" — no existing
            // sessions for a brand-new user.
            if let Err(e) = user_dir.update_roles(&write_name, roles, 0) {
                return Err((e.to_string(), true));
            }
        }
        Ok(user_id)
    }))
    .await;
    let user_id = match written {
        Ok(Ok(id)) => id,
        Ok(Err((msg, true))) => {
            return crate::db_handler::db_error_response(
                "query",
                format!("user '{name}' was created but role attachment failed: {msg}"),
            );
        }
        Ok(Err((msg, false))) => {
            let code = if msg.contains("exists") {
                "user_exists"
            } else {
                "query"
            };
            return crate::db_handler::db_error_response(code, msg);
        }
        Err(_) => {
            return crate::db_handler::db_error_response(
                "internal_error",
                "create_scram_user failed",
            );
        }
    };

    DbResponse::UserCreated {
        name,
        user_id: user_id.to_vec(),
    }
}

/// `SetSuperuser` wire op (task #557) — grant or revoke superuser status on
/// an existing SCRAM-directory account.
///
/// Authorization + HMAC gate (in this order, mirroring `create_scram_user`'s
/// pattern):
///   1. Caller must hold an already-superuser session (`permission_denied`
///      otherwise; checked FIRST, before the HMAC gate, so a missing/wrong
///      hmac on a non-superuser session still returns `permission_denied`).
///   2. Handler must be built with `AdminGlue` (`not_supported` otherwise).
///   3. The op must carry a hex HMAC-SHA256 tag over
///      [`canonical_db_request`] keyed by
///      (`hmac_required` if missing, `hmac_mismatch` if wrong). This is the
///      same "did-you-mean-it" mechanism as destructive `BatchOp`s
///      (tasks #542/#551/#554) — see `check_destructive_hmacs`'s doc
///      comment. The check is inlined here (NOT routed through
///      `check_destructive_hmacs`) because `SetSuperuser` is a top-level
///      `DbRequest`, not a `BatchOp` inside a batch.
///
/// On a successful grant/revoke, `FjallUserDirectory::set_superuser`
/// atomically flips the flag, bumps `tickets_invalid_before_ns`,
/// adjusts `superuser_count`, and fsyncs.
///
/// Error-code conventions (chosen to match existing codebase vocabulary —
/// see task brief §6: "consistency with the rest of the codebase's
/// vocabulary matters more than matching this brief literally"):
///   - Target user doesn't exist → `not_found` (matches `GrantRole`'s
///     precedent for "user doesn't exist", and `admin_describe` /
///     `admin_replication` / `admin_users_roles`'s shared `not_found`
///     code for "target entity doesn't exist").
///   - Last-superuser revoke refused → `invalid_owner` (matches
///     `admin_access.rs`'s `ERR_INVALID_OWNER = "invalid_owner"` used by
///     the chown-to-OWNER_SYSTEM refusal — same flavour: a privileged
///     mutation refused on system-integrity grounds).
///   - Any other directory error → `query` (the generic fallback used by
///     every admin handler for untyped `Error::Encoding` / storage
///     failures).
pub(crate) async fn set_superuser(
    admin: Option<&AdminGlue>,
    session: &Session,
    maintenance: Option<WriterDrainGuard>,
    user: String,
    on: bool,
    hmac: Option<String>,
    request_canonical: Option<Vec<u8>>,
) -> DbResponse {
    // 1. Permission gate FIRST (mirrors `create_scram_user`'s ordering — a
    //    non-superuser session gets `permission_denied` regardless of the
    //    hmac field's presence/validity).
    if !session.permissions.is_superuser {
        return crate::db_handler::db_error_response(
            "permission_denied",
            "set_superuser requires superuser",
        );
    }
    // 2. AdminGlue unwrap.
    let admin = match admin {
        Some(a) => a,
        None => {
            return crate::db_handler::db_error_response(
                "not_supported",
                "handler built without AdminGlue (no user_dir)",
            )
        }
    };

    // 3. Inline HMAC gate (this op is NOT a BatchOp, so it bypasses
    //    `check_destructive_hmacs`).
    let Some(canonical) = request_canonical else {
        return crate::db_handler::db_error_response(
            "hmac_required",
            "missing canonical encoding for required request",
        );
    };
    let Some(tag) = hmac.as_ref() else {
        return crate::db_handler::db_error_response(
            "hmac_required",
            "set_superuser missing `hmac` field",
        );
    };
    if !canon::verify_tag_hex(&session.hmac_key(), &canonical, tag) {
        return crate::db_handler::db_error_response(
            "hmac_mismatch",
            "set_superuser `hmac` does not match canonical input",
        );
    }

    // 4. Op itself.
    let now_ns = match UnixNanos::try_now() {
        Ok(now) => now.as_u64(),
        Err(_) => {
            return crate::db_handler::db_error_response("auth_failed", "authentication failed")
        }
    };
    // The write fsyncs and ends the sessions it revokes: off the async worker.
    let user_dir = Arc::clone(&admin.user_dir);
    let target = user.clone();
    let Some(job) = user_dir
        .background_jobs()
        .try_start(JobKind::DirectoryWrite)
    else {
        return server_busy_response();
    };
    let written = tokio::task::spawn_blocking(job.cover_blocking(move || {
        let _maintenance = maintenance;
        user_dir.set_superuser(&target, on, now_ns)
    }))
    .await;
    let Ok(written) = written else {
        return crate::db_handler::db_error_response("internal_error", "set_superuser failed");
    };
    match written {
        Ok(_) => DbResponse::SuperuserSet { user, on },
        Err(e) => {
            let msg = e.to_string();
            // Surface a typed code for the two cases clients most want to
            // distinguish (target-missing vs last-superuser-refusal); fall
            // back to `query` for anything else.
            let code = if msg.contains("not found") {
                "not_found"
            } else if msg.contains("last remaining superuser") {
                "invalid_owner"
            } else {
                "query"
            };
            crate::db_handler::db_error_response(code, msg)
        }
    }
}

/// `SetReplicator` wire op (task #621) — grant or revoke replication-API
/// access on an existing SCRAM-directory account. Mirrors `set_superuser`
/// almost literally (permission gate → HMAC gate → op), but WITHOUT the
/// last-remaining-account specific error code: `set_replicator` has no
/// last-remaining guard (zero replicators is a normal state), so its
/// directory error surface only ever needs `not_found` (target missing) or
/// the generic `query` fallback.
///
/// Authorization + HMAC gate (same order as `set_superuser`):
///   1. Caller must hold an already-superuser session (`permission_denied`
///      otherwise; checked FIRST, before the HMAC gate).
///   2. Handler must be built with `AdminGlue` (`not_supported` otherwise).
///   3. The op must carry a hex HMAC-SHA256 tag over
///      [`canonical_db_request`] keyed by
///      (`hmac_required` if missing, `hmac_mismatch` if wrong).
pub(crate) async fn set_replicator(
    admin: Option<&AdminGlue>,
    session: &Session,
    maintenance: Option<WriterDrainGuard>,
    user: String,
    on: bool,
    hmac: Option<String>,
    request_canonical: Option<Vec<u8>>,
) -> DbResponse {
    // 1. Permission gate FIRST (mirrors `set_superuser`'s ordering).
    if !session.permissions.is_superuser {
        return crate::db_handler::db_error_response(
            "permission_denied",
            "set_replicator requires superuser",
        );
    }
    // 2. AdminGlue unwrap.
    let admin = match admin {
        Some(a) => a,
        None => {
            return crate::db_handler::db_error_response(
                "not_supported",
                "handler built without AdminGlue (no user_dir)",
            )
        }
    };

    // 3. Inline HMAC gate (this op is NOT a BatchOp, so it bypasses
    //    `check_destructive_hmacs`).
    let Some(canonical) = request_canonical else {
        return crate::db_handler::db_error_response(
            "hmac_required",
            "missing canonical encoding for required request",
        );
    };
    let Some(tag) = hmac.as_ref() else {
        return crate::db_handler::db_error_response(
            "hmac_required",
            "set_replicator missing `hmac` field",
        );
    };
    if !canon::verify_tag_hex(&session.hmac_key(), &canonical, tag) {
        return crate::db_handler::db_error_response(
            "hmac_mismatch",
            "set_replicator `hmac` does not match canonical input",
        );
    }

    // 4. Op itself.
    let now_ns = match UnixNanos::try_now() {
        Ok(now) => now.as_u64(),
        Err(_) => {
            return crate::db_handler::db_error_response("auth_failed", "authentication failed")
        }
    };
    let user_dir = Arc::clone(&admin.user_dir);
    let target = user.clone();
    let Some(job) = user_dir
        .background_jobs()
        .try_start(JobKind::DirectoryWrite)
    else {
        return server_busy_response();
    };
    let written = tokio::task::spawn_blocking(job.cover_blocking(move || {
        let _maintenance = maintenance;
        user_dir.set_replicator(&target, on, now_ns)
    }))
    .await;
    let Ok(written) = written else {
        return crate::db_handler::db_error_response("internal_error", "set_replicator failed");
    };
    match written {
        Ok(_) => DbResponse::ReplicatorSet { user, on },
        Err(e) => {
            let msg = e.to_string();
            let code = if msg.contains("not found") {
                "not_found"
            } else {
                "query"
            };
            crate::db_handler::db_error_response(code, msg)
        }
    }
}

/// `ChangePasswordChallenge` (spec §12.5 step 1) — issue a fresh
/// server-side challenge bound to the caller's own session.
///
/// Authorization: none beyond "you hold a valid session" — the caller can
/// only ever change their own password (proven by the SCRAM proof-of-old-
/// password in [`change_password_verify`]), so there is nothing extra to
/// gate here (per the task brief: adding a role/permission check would be
/// redundant with, or could conflict with, the SCRAM verification itself).
pub(crate) async fn change_password_challenge(
    admin: Option<&AdminGlue>,
    session: &Session,
    client_nonce_cp: Vec<u8>,
) -> DbResponse {
    let admin = match admin {
        Some(a) => a,
        None => {
            return crate::db_handler::db_error_response(
                "not_supported",
                "handler built without AdminGlue (no user_dir)",
            )
        }
    };
    let Some(nonce) = as_array_32(&client_nonce_cp) else {
        return crate::db_handler::db_error_response(
            "validation",
            "client_nonce_cp must be 32 bytes",
        );
    };

    let Some(record) = admin.user_dir.lookup_by_name(&session.username) else {
        // The session's own user vanished (e.g. concurrently deleted).
        // Treat as auth failure rather than leaking existence info.
        return crate::db_handler::db_error_response("auth_failed", "user not found");
    };
    // A bootstrap-token session proves the token as the old password: the
    // account's own verifier is by now a random value nobody knows.
    let record = session.bootstrap_verifier().cloned().unwrap_or(record);

    let now_ns = match UnixNanos::try_now() {
        Ok(now) => now.as_u64(),
        Err(_) => {
            return crate::db_handler::db_error_response("auth_failed", "authentication failed")
        }
    };
    let view = match start_change_password_challenge(
        session,
        record.salt,
        record.kdf_params,
        nonce,
        now_ns,
    ) {
        Ok(view) => view,
        Err(_) => {
            return crate::db_handler::db_error_response("auth_failed", "authentication failed")
        }
    };

    DbResponse::ChangePasswordChallenge {
        server_nonce_cp: view.server_nonce_cp.to_vec(),
        salt: view.salt.to_vec(),
        kdf_memory_kb: view.kdf_params.memory_kb,
        kdf_time: view.kdf_params.time,
        kdf_parallelism: view.kdf_params.parallelism,
        kdf_argon2_version: view.kdf_params.argon2_version,
    }
}

/// `ChangePasswordVerify` (spec §12.5 step 2) — verify the old-password
/// SCRAM proof, and on success persist the new credentials together with the
/// caller's choice about the login keys and bump `tickets_invalid_before_ns`.
/// The directory's session fence then ends every live session of this user,
/// this one included (spec §12.5.3).
///
/// In a session the bootstrap token opened, the old password is that token and
/// the change is allowed only while the account has no password of its own.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn change_password_verify(
    admin: Option<&AdminGlue>,
    maintenance: Option<WriterDrainGuard>,
    audit: Option<&Arc<AuditChainWriter>>,
    session: &Session,
    client_proof_old: Vec<u8>,
    new_salt: Vec<u8>,
    new_stored_key: Vec<u8>,
    new_server_key: Vec<u8>,
    active_keys: ActiveKeysChoice,
) -> DbResponse {
    let admin = match admin {
        Some(a) => a,
        None => {
            return crate::db_handler::db_error_response(
                "not_supported",
                "handler built without AdminGlue (no user_dir)",
            )
        }
    };
    let (Some(proof_old), Some(salt_new), Some(stored_key_new), Some(server_key_new)) = (
        as_array_32(&client_proof_old),
        as_array_16(&new_salt),
        as_array_32(&new_stored_key),
        as_array_32(&new_server_key),
    ) else {
        return crate::db_handler::db_error_response(
            "validation",
            "changePasswordVerify: wrong field length \
                      (client_proof_old/new_stored_key/new_server_key=32 bytes, new_salt=16 bytes)",
        );
    };

    let Some(record) = admin.user_dir.lookup_by_name(&session.username) else {
        return crate::db_handler::db_error_response("auth_failed", "user not found");
    };
    let record = session.bootstrap_verifier().cloned().unwrap_or(record);

    let request = ChangePwRequest {
        client_proof_old: proof_old,
        new_salt: salt_new,
        new_stored_key: stored_key_new,
        new_server_key: server_key_new,
    };

    let now_ns = match UnixNanos::try_now() {
        Ok(now) => now.as_u64(),
        Err(_) => {
            return crate::db_handler::db_error_response("auth_failed", "authentication failed")
        }
    };
    let apply = match verify_change_password_request_with_sid(
        session,
        &session.session_id,
        record.salt,
        &record.stored_key,
        record.kdf_params,
        &request,
        // `current_kdf_params` is what gets persisted verbatim as the
        // user's NEW `kdf_params` (see `ChangePwApply::kdf_params` doc
        // comment). This MUST be the user's own current `record.kdf_params`
        // — the same value echoed in the `ChangePasswordChallenge` response
        // — NOT the server's global `admin.kdf` default for brand-new
        // users. The two coincide today (single global KDF policy, no
        // per-user override), but diverge the moment KDF params are
        // rotated or tuned per-user: passing `admin.kdf` here would
        // persist the WRONG kdf_params alongside stored_key/server_key
        // that the client actually derived under `record.kdf_params`,
        // corrupting the user's next login.
        record.kdf_params,
        now_ns,
    ) {
        Ok(apply) => apply,
        Err(_) => {
            return crate::db_handler::db_error_response(
                "auth_failed",
                "changePasswordVerify: proof_old verification failed",
            );
        }
    };

    let active_keys = match active_keys {
        ActiveKeysChoice::KeepActive => ActiveKeys::Keep,
        ActiveKeysChoice::RevokeAll => ActiveKeys::Revoke,
    };
    // One atomic write: the new credentials, the key choice, its audit record
    // and the `tickets_invalid_before_ns` bump. It runs on a blocking thread
    // together with the server audit entry, so a dropped request splits
    // neither from it.
    let initial = session.bootstrap_verifier().is_some();
    let user_dir = Arc::clone(&admin.user_dir);
    let username = session.username.clone();
    let audit = audit.filter(|_| initial).cloned();
    let origin = audit_origin(session);
    let Some(job) = user_dir
        .background_jobs()
        .try_start(JobKind::DirectoryWrite)
    else {
        return server_busy_response();
    };
    let written = tokio::task::spawn_blocking(job.cover_blocking(move || {
        let _maintenance = maintenance;
        let written = if initial {
            user_dir.set_initial_password(&username, apply, active_keys, now_ns)
        } else {
            user_dir
                .update_credentials(&username, apply, active_keys, now_ns)
                .map(drop)
        };
        if let (Ok(()), Some(audit)) = (&written, audit) {
            audit_initial_password(&audit, origin, username, now_ns);
        }
        written
    }))
    .await;
    let Ok(written) = written else {
        return crate::db_handler::db_error_response(
            "internal_error",
            "changePasswordVerify: persist failed",
        );
    };
    if let Err(e) = written {
        // The only refusal of a well-formed initial set: it was already used.
        let code = match e {
            shamir_connect::Error::InvalidInput(_) if initial => "auth_failed",
            _ => "query",
        };
        return crate::db_handler::db_error_response(
            code,
            format!("changePasswordVerify: persist failed: {e}"),
        );
    }

    DbResponse::ChangePasswordOk
}

/// Transport label and session-id prefix of a server audit entry.
fn audit_origin(session: &Session) -> (&'static str, [u8; 8]) {
    let transport = match session.transport_kind {
        TransportKind::Tcp => "tcp",
        TransportKind::WebSocket => "ws",
        TransportKind::Unix => "unix",
        TransportKind::Quic => "quic",
        TransportKind::Jack => "jack",
    };
    let mut sid_prefix = [0u8; 8];
    sid_prefix.copy_from_slice(&session.session_id[..8]);
    (transport, sid_prefix)
}

/// Server audit-log entry for the first password of a bootstrap account; the
/// directory's own audit record was already written with the password.
fn audit_initial_password(
    audit: &AuditChainWriter,
    (transport, sid_prefix): (&'static str, [u8; 8]),
    username: String,
    now_ns: u64,
) {
    if let Err(error) = audit.append(
        "bootstrap_password_set",
        transport,
        username,
        "",
        sid_prefix,
        "ok",
        Vec::new(),
        now_ns,
    ) {
        tracing::error!(%error, "audit append rejected the initial password event");
    }
}

/// Explicit allowlist of admin/DDL ops exempted from the coarse wire-admin
/// gate (task #553, per `docs/dev-artifacts/design/root-user-group-dac-posture-550-decision.md`
/// §2), never derived from `is_write()` or any other classifier.
///
/// Each exempted op still runs its OWN independent per-table/per-path
/// `authorize_access` check further down the stack — this predicate only
/// stops the coarse gate from blocking it outright; it grants nothing by
/// itself. The dictionary ops are data-plane: the engine requires rights on
/// the repo or on one of its tables (`admin_interner.rs`).
///
/// The caller applies this allowlist only to leaves of `BatchTreeVisitor`.
/// Containers are not exemptions: every nested leaf still undergoes the
/// coarse gate and its own per-resource authorization. The other 6 ops that
/// `is_write() == false` covers (`GetBufferConfig`, `ChangesSince`,
/// `ListValidators`, `ListPublications`, `ListSubscriptions`,
/// `ReplicationStatus`) are deliberately excluded too
/// — extending the exemption to any of them is a separate, deliberate
/// decision to be made individually, not swept in by a blanket classifier.
pub(crate) fn is_coarse_admin_gate_exempt(op: &BatchOp) -> bool {
    matches!(
        op,
        BatchOp::List(_)
            | BatchOp::AccessTree(_)
            | BatchOp::DescribeTable(_)
            | BatchOp::InternerDump(_)
            | BatchOp::InternerTouch(_)
            // R1c 2b-1: the application-schema op is authorized inside the
            // engine handler per design §5.2 — `Read` on the database for
            // status (`Manage` will gate plan/apply in their steps). The
            // plan/apply arms still fail there with the documented temporary
            // error, so the exemption grants nothing today.
            | BatchOp::ApplicationSchema(_)
            | BatchOp::GetTableSchema(_)
            // R4b-1: the activity view's read-only listing. `scope: All`
            // (other users' work) requires `ResourcePath::ActivityView` +
            // `Action::Manage` through the normal `authorize_access` path
            // inside the paging worker; `scope: Own` is open to any
            // authenticated user and returns only that user's rows. This
            // exemption only stops the coarse superuser gate from blocking
            // it — it grants nothing by itself.
            | BatchOp::ListActivity(_)
            // The cancellation workers check ownership or ActivityView:Manage.
            | BatchOp::CancelRequest(_)
            // Same for the operator cancels: the exemption grants nothing.
            | BatchOp::CancelTx(_)
            | BatchOp::CancelCursorAdmin(_)
            // R4b step 4: the shape listing/wipe. Only the coarse superuser
            // gate is stopped — both ops enforce `ActivityView` +
            // `Action::Manage` inside their handler.
            | BatchOp::ListShapeStats(_)
            | BatchOp::ResetShapeStats(_)
    )
}

/// The coarse superuser gate of `Execute`: the alias of the first admin op a
/// non-superuser may not send, being neither exempt nor admitted by a granted
/// right.
pub(crate) async fn refused_admin_op(
    db: &ShamirDb,
    session: &Session,
    batch: &BatchRequest,
) -> Option<String> {
    if session.permissions.is_superuser {
        return None;
    }
    let actor = session_actor(session);
    for visit in BatchTreeVisitor::new(&batch.queries).filter(|visit| visit.body_depth().is_none())
    {
        let op = &visit.entry.op;
        if op.is_admin()
            && !is_coarse_admin_gate_exempt(op)
            && !db.admitted_by_rights(&actor, op).await
        {
            return Some(visit.op.0.to_string());
        }
    }
    None
}

fn as_array_32(bytes: &[u8]) -> Option<[u8; 32]> {
    <[u8; 32]>::try_from(bytes).ok()
}

fn as_array_16(bytes: &[u8]) -> Option<[u8; limits::SALT_BYTES]> {
    <[u8; limits::SALT_BYTES]>::try_from(bytes).ok()
}

/// Walk the complete static batch tree and verify each operation gated by the
/// canonical HMAC policy. ForEach bodies are checked as unresolved templates,
/// before iteration; the same operation tag covers that template operation.
///
/// Covers every Required operation classified by `canon::hmac_policy`,
/// including newly gated function, validator, and replication drops. Errors
/// use `hmac_required` for missing canonical/tag data and `hmac_mismatch` for
/// an invalid tag. Authentication has already happened; this is a
/// confirmation gate.
pub(crate) fn check_destructive_hmacs(
    session: &Session,
    db_name: &str,
    batch: &BatchRequest,
) -> Result<(), (String, &'static str, String)> {
    // Lazy derive only when there's at least one destructive op.
    let mut key_opt: Option<[u8; 32]> = None;
    let key = |k: &mut Option<[u8; 32]>| -> [u8; 32] {
        if let Some(v) = *k {
            return v;
        }
        let derived = session.hmac_key();
        *k = Some(derived);
        derived
    };

    for visit in BatchTreeVisitor::new(&batch.queries) {
        // Entries are keyed by request-local operation slots (no textual
        // alias remains on the tree entry); diagnostics name the slot.
        let alias = visit.op.0.to_string();
        let op = &visit.entry.op;
        if canon::hmac_policy(op) == canon::HmacPolicy::NotGated {
            continue;
        }
        let canonical = match canon::canonical_batch_op(db_name, op) {
            Ok(canonical) => canonical,
            Err(canon::CanonicalOpError::UnsupportedOperation) => {
                return Err((
                    alias.to_owned(),
                    "hmac_required",
                    "required HMAC operation has no canonical encoding".to_string(),
                ));
            }
            Err(canon::CanonicalOpError::Encoding(_)) => {
                return Err((
                    alias.to_owned(),
                    "hmac_required",
                    "required HMAC operation canonical encoding failed".to_string(),
                ));
            }
        };
        let Some(tag) = canon::supplied_hmac(op) else {
            return Err((
                alias.to_owned(),
                "hmac_required",
                "destructive op missing `hmac` field".to_string(),
            ));
        };
        if !canon::verify_tag_hex(&key(&mut key_opt), &canonical, tag) {
            return Err((
                alias.to_owned(),
                "hmac_mismatch",
                "destructive op `hmac` does not match canonical input".to_string(),
            ));
        }
    }
    Ok(())
}
