//! The four key-administration wire operations: list, begin enrollment,
//! complete enrollment, revoke. List and begin only read; the two that write
//! hold the directory lock across a disk flush, so their commit runs on a
//! blocking thread.
//!
//! Logging rule: never log public keys, signatures, nonces or challenge
//! ids; `db_error_response` already logs the refusal label.

use std::sync::Arc;

use shamir_connect::common::credential::{build_auth_key_enrollment_transcript, UserPublicKey};
use shamir_connect::common::crypto::{ed25519_verify_strict, sha256};
use shamir_connect::common::error::Error;
use shamir_connect::common::time::UnixNanos;
use shamir_connect::common::types::{BindingMode, TransportKind};
use shamir_connect::common::username::NormalizedUsername;
use shamir_connect::server::admin::UserDirectory;
use shamir_connect::server::session::Session;
use shamir_db::engine::table::writer_drain_barrier::WriterDrainGuard;
use shamir_query_types::auth::auth_key::AuthKeyAlgorithm;
use shamir_query_types::wire::DbResponse;
use shamir_server_security::auth_keys::{
    auth_key_fingerprint, authorize_key_admin, AuthKeyEnrollError, AuthKeyEnrollment,
    AuthKeyRevokeError, KeyAdminAction, KeyAdminCaller, KeyAdminChannel, KeyAdminDenial,
    ED25519_PUBLIC_KEY_BYTES, MAX_ACTIVE_AUTH_KEYS_PER_USER, MAX_AUTH_KEY_LABEL_BYTES,
};
use shamir_server_security::background::JobKind;

use super::super::admin::AdminGlue;
use super::auth_key_challenges::{AuthKeyEnrollmentChallenges, ChallengeError, IssueEnrollment};
use crate::engine::db_handler::activity::server_busy_response;

/// Per-operation context assembled by the dispatch bridge.
pub(crate) struct KeyAdminContext<'a> {
    pub admin: Option<&'a AdminGlue>,
    pub session: &'a Session,
    pub challenges: &'a AuthKeyEnrollmentChallenges,
}

/// How recent the session's primary login must be for key administration.
pub(crate) const KEY_ADMIN_FRESH_AUTH_WINDOW_NS: u64 = 5 * shamir_connect::common::time::ns::MINUTE;

/// Whether the primary login of `session` allows key administration.
pub(crate) fn is_fresh_login(session: &Session, now_ns: u64) -> bool {
    now_ns.saturating_sub(session.created_at_ns) <= KEY_ADMIN_FRESH_AUTH_WINDOW_NS
}

/// Target account of a key-administration operation.
struct ResolvedTarget {
    user_id: [u8; 16],
    username: String,
}

/// Everything the per-op logic needs after the shared gates.
struct Prepared<'a> {
    admin: &'a AdminGlue,
    target: ResolvedTarget,
}

/// Map the wire transport onto the key-admin channel classification.
fn key_admin_channel(session: &Session) -> KeyAdminChannel {
    match (session.transport_kind, session.binding_mode) {
        (TransportKind::Unix, _) => KeyAdminChannel::LocalIpc,
        (TransportKind::WebSocket | TransportKind::Quic, BindingMode::TlsNoExport) => {
            KeyAdminChannel::Browser
        }
        // Every mcp-jack request is signed with a login key of the account.
        (TransportKind::Jack, _)
        | (TransportKind::Tcp | TransportKind::WebSocket | TransportKind::Quic, _) => {
            KeyAdminChannel::Native
        }
    }
}

/// Map a directory error onto the shared refusal labels. Never puts key
/// material into the message.
fn map_dir_error(e: &Error) -> DbResponse {
    match e {
        Error::UserNotFound => crate::db_handler::db_error_response("not_found", "unknown user"),
        Error::InvalidInput(_) | Error::InvalidUsername(_) => {
            crate::db_handler::db_error_response("validation", "invalid key-admin request")
        }
        _ => crate::db_handler::db_error_response("internal_error", "directory operation failed"),
    }
}

/// Refuse on a key-admin policy denial with a short distinct message.
fn denial_response(denial: KeyAdminDenial) -> DbResponse {
    match denial {
        KeyAdminDenial::ChannelNotAllowed => crate::db_handler::db_error_response(
            "permission_denied",
            "key administration requires a native or local IPC channel",
        ),
        KeyAdminDenial::FreshAuthRequired => crate::db_handler::db_error_response(
            "permission_denied",
            "key administration requires a fresh primary login",
        ),
        KeyAdminDenial::NotAdministrator => crate::db_handler::db_error_response(
            "permission_denied",
            "key administration requires administrator rights",
        ),
    }
}

/// Bytes of the username kept in the audit actor (the directory bounds the
/// whole actor to 128).
const ACTOR_NAME_BYTES: usize = 64;

/// Bounded, secret-free audit actor: the user (name and immutable id) and the
/// session prefix.
fn actor_string(session: &Session) -> String {
    let mut end = session.username.len().min(ACTOR_NAME_BYTES);
    while !session.username.is_char_boundary(end) {
        end -= 1;
    }
    format!(
        "{} user-{} session-{}",
        &session.username[..end],
        hex::encode(session.user_id),
        hex::encode(&session.session_id[..8])
    )
}

/// Shared gates: clock, admin glue, target resolution, policy. Ordered so
/// a non-superuser probe for a foreign username is refused BEFORE any
/// directory lookup (no user-existence leak).
fn prepare<'a>(
    ctx: &KeyAdminContext<'a>,
    for_user: Option<&str>,
    action: KeyAdminAction,
    now_ns: u64,
) -> Result<Prepared<'a>, Box<DbResponse>> {
    let Some(admin) = ctx.admin else {
        return Err(Box::new(crate::db_handler::db_error_response(
            "not_supported",
            "handler built without AdminGlue (no user_dir)",
        )));
    };

    let fresh_primary_auth = is_fresh_login(ctx.session, now_ns);
    let caller = KeyAdminCaller {
        user_id: ctx.session.user_id,
        superuser: ctx.session.permissions.is_superuser,
        fresh_primary_auth,
        channel: key_admin_channel(ctx.session),
    };

    let target = match for_user {
        None => {
            let Some(state) = admin.user_dir.state_by_user_id(&ctx.session.user_id) else {
                return Err(Box::new(crate::db_handler::db_error_response(
                    "not_found",
                    "unknown user",
                )));
            };
            if state.username != ctx.session.username {
                return Err(Box::new(crate::db_handler::db_error_response(
                    "not_found",
                    "unknown user",
                )));
            }
            ResolvedTarget {
                user_id: ctx.session.user_id,
                username: state.username,
            }
        }
        Some(name) => {
            let normalized = match NormalizedUsername::from_raw(name) {
                Ok(n) => n,
                Err(_) => {
                    return Err(Box::new(crate::db_handler::db_error_response(
                        "validation",
                        "invalid target username",
                    )));
                }
            };
            let stored_name = match admin.user_dir.stored_name(name) {
                Ok(Some(stored_name)) => stored_name,
                Ok(None) => {
                    return Err(Box::new(crate::db_handler::db_error_response(
                        "not_found",
                        "unknown user",
                    )));
                }
                Err(error) => return Err(Box::new(map_dir_error(&error))),
            };
            let Some(user_id) = admin.user_dir.user_id(&stored_name) else {
                return Err(Box::new(crate::db_handler::db_error_response(
                    "not_found",
                    "unknown user",
                )));
            };
            let Some(state) = admin.user_dir.state_by_user_id(&user_id) else {
                return Err(Box::new(crate::db_handler::db_error_response(
                    "not_found",
                    "unknown user",
                )));
            };
            if state.username != stored_name {
                return Err(Box::new(crate::db_handler::db_error_response(
                    "not_found",
                    "unknown user",
                )));
            }
            if normalized.as_str() == ctx.session.username && stored_name == ctx.session.username {
                ResolvedTarget {
                    user_id: ctx.session.user_id,
                    username: stored_name,
                }
            } else {
                // Refuse non-administrators before the existence probe for
                // every target other than the caller's stored account.
                if !ctx.session.permissions.is_superuser {
                    return Err(Box::new(denial_response(KeyAdminDenial::NotAdministrator)));
                }
                let Some(id) = admin.user_dir.user_id(&stored_name) else {
                    return Err(Box::new(crate::db_handler::db_error_response(
                        "not_found",
                        "unknown user",
                    )));
                };
                ResolvedTarget {
                    user_id: id,
                    username: stored_name,
                }
            }
        }
    };

    if let Err(denial) = authorize_key_admin(&caller, target.user_id, action) {
        return Err(Box::new(denial_response(denial)));
    }

    Ok(Prepared { admin, target })
}

/// List every authentication key (active and revoked) of the target user.
pub(crate) fn list_auth_keys(ctx: KeyAdminContext<'_>, for_user: Option<String>) -> DbResponse {
    let now_ns = match UnixNanos::try_now() {
        Ok(now) => now.0,
        Err(_) => {
            return crate::db_handler::db_error_response("internal_error", "clock unavailable");
        }
    };
    let prepared = match prepare(&ctx, for_user.as_deref(), KeyAdminAction::List, now_ns) {
        Ok(p) => p,
        Err(response) => return *response,
    };
    match prepared
        .admin
        .user_dir
        .list_auth_keys_by_user_id(&prepared.target.user_id)
    {
        Ok(keys) => DbResponse::AuthKeysListed {
            user: Some(prepared.target.username),
            keys: keys.iter().map(|k| k.to_view()).collect(),
        },
        Err(e) => map_dir_error(&e),
    }
}

/// Begin key enrollment: validate the key material, mint a single-use
/// challenge bound to this server instance and the approving session.
pub(crate) fn begin_enrollment(
    ctx: KeyAdminContext<'_>,
    for_user: Option<String>,
    algorithm: AuthKeyAlgorithm,
    public_key: Vec<u8>,
    label: String,
) -> DbResponse {
    let now_ns = match UnixNanos::try_now() {
        Ok(now) => now.0,
        Err(_) => {
            return crate::db_handler::db_error_response("internal_error", "clock unavailable");
        }
    };
    let prepared = match prepare(&ctx, for_user.as_deref(), KeyAdminAction::Add, now_ns) {
        Ok(p) => p,
        Err(response) => return *response,
    };
    let admin = prepared.admin;
    let target = &prepared.target;

    if public_key.len() != ED25519_PUBLIC_KEY_BYTES {
        return crate::db_handler::db_error_response("validation", "invalid public key length");
    }
    let fingerprint = match auth_key_fingerprint(algorithm, &public_key) {
        Ok(f) => f,
        Err(_) => {
            return crate::db_handler::db_error_response("validation", "invalid public key");
        }
    };
    if label.len() > MAX_AUTH_KEY_LABEL_BYTES || label.chars().any(char::is_control) {
        return crate::db_handler::db_error_response("validation", "invalid key label");
    }

    let Some(state) = admin.user_dir.state_by_user_id(&target.user_id) else {
        return crate::db_handler::db_error_response("not_found", "unknown user");
    };
    if state.disabled || state.credentials_quarantined {
        return crate::db_handler::db_error_response(
            "permission_denied",
            "account cannot enroll authentication keys",
        );
    }

    let active_count = match admin.user_dir.list_auth_keys_by_user_id(&target.user_id) {
        Ok(keys) => keys.iter().filter(|k| k.is_active()).count(),
        Err(e) => return map_dir_error(&e),
    };
    if active_count >= MAX_ACTIVE_AUTH_KEYS_PER_USER {
        return crate::db_handler::db_error_response(
            "validation",
            "maximum active authentication keys reached",
        );
    }

    let issued = ctx.challenges.issue(
        IssueEnrollment {
            target_user_id: target.user_id,
            target_username: target.username.clone(),
            algorithm,
            fingerprint,
            label,
            approving_session: ctx.session.session_id,
            approving_user_id: ctx.session.user_id,
            credential_epoch: state.credential_epoch,
        },
        now_ns,
    );
    match issued {
        Ok(challenge) => DbResponse::AuthKeyEnrollmentChallenge {
            user: Some(target.username.clone()),
            challenge_id: challenge.challenge_id,
            nonce: challenge.nonce.to_vec(),
            expires_at_ns: challenge.expires_at_ns,
        },
        Err(ChallengeError::Capacity | ChallengeError::UserCapacity) => {
            crate::db_handler::db_error_response(
                "validation",
                "too many pending enrollment challenges",
            )
        }
        Err(_) => {
            crate::db_handler::db_error_response("internal_error", "challenge issuance failed")
        }
    }
}

/// Complete a key enrollment: consume the challenge, verify the binding and
/// the signature over the enrollment transcript, then commit through the
/// directory at the credential epoch the challenge was issued for.
/// `maintenance` is held until the commit is on disk.
pub(crate) async fn add_auth_key(
    ctx: KeyAdminContext<'_>,
    maintenance: Option<WriterDrainGuard>,
    for_user: Option<String>,
    challenge_id: String,
    public_key: Vec<u8>,
    signature: Vec<u8>,
) -> DbResponse {
    let now_ns = match UnixNanos::try_now() {
        Ok(now) => now.0,
        Err(_) => {
            return crate::db_handler::db_error_response("internal_error", "clock unavailable");
        }
    };
    let prepared = match prepare(&ctx, for_user.as_deref(), KeyAdminAction::Add, now_ns) {
        Ok(p) => p,
        Err(response) => return *response,
    };
    let admin = prepared.admin;
    let target = prepared.target;

    // 1. Single-use consumption (before any other check).
    let record = match ctx.challenges.consume(&challenge_id, now_ns) {
        Ok(record) => record,
        Err(ChallengeError::Expired) => {
            return crate::db_handler::db_error_response(
                "validation",
                "enrollment challenge expired",
            );
        }
        Err(ChallengeError::UnknownOrUsed) => {
            return crate::db_handler::db_error_response(
                "validation",
                "enrollment challenge is unknown or already used",
            );
        }
        Err(_) => {
            return crate::db_handler::db_error_response(
                "internal_error",
                "challenge consumption failed",
            );
        }
    };

    // 2. Server-instance binding.
    if ctx.challenges.instance_binding() != Some(record.server_binding) {
        return crate::db_handler::db_error_response(
            "conflicting_binding",
            "challenge was issued by another server instance",
        );
    }

    // 3. Challenge-to-request binding checks.
    let mismatch = record.target_user_id != target.user_id
        || record.target_username != target.username
        || record.approving_session != ctx.session.session_id
        || public_key.len() != ED25519_PUBLIC_KEY_BYTES
        || auth_key_fingerprint(record.algorithm, &public_key).ok()
            != Some(record.fingerprint.clone());
    if mismatch {
        return crate::db_handler::db_error_response(
            "conflicting_binding",
            "request does not match the enrollment challenge",
        );
    }

    // 4. Signature over the transcript — BEFORE any directory mutation.
    let Ok(pk) = <[u8; 32]>::try_from(public_key.as_slice()) else {
        return crate::db_handler::db_error_response("validation", "invalid public key length");
    };
    let Ok(sig) = <[u8; 64]>::try_from(signature.as_slice()) else {
        return crate::db_handler::db_error_response("validation", "invalid signature length");
    };
    let Some(identity) = ctx.challenges.server_identity() else {
        return crate::db_handler::db_error_response(
            "internal_error",
            "server identity unavailable",
        );
    };
    // During a rotation overlap a session may still hold the previous key.
    let signed = [Some(identity.current_pub()), identity.previous_pub()]
        .into_iter()
        .flatten()
        .any(|server_key| {
            let transcript = build_auth_key_enrollment_transcript(
                &sha256(&server_key),
                &record.target_username,
                &UserPublicKey::from_bytes(pk),
                &challenge_id,
                &record.nonce,
                record.expires_at_ns,
            );
            ed25519_verify_strict(&pk, &transcript, &sig)
        });
    if !signed {
        return crate::db_handler::db_error_response(
            "auth_failed",
            "enrollment signature rejected",
        );
    }

    // 5. Commit. The directory rechecks the account and the epoch under its
    //    write lock. Bounded, secret-free actor (no key/signature bytes).
    // Preserve the directory's stored spelling for the reply after the target
    // is moved into the blocking write.
    let stored_user = target.username.clone();
    let actor = actor_string(ctx.session);
    let user_dir = Arc::clone(&admin.user_dir);
    let Some(job) = user_dir
        .background_jobs()
        .try_start(JobKind::DirectoryWrite)
    else {
        return server_busy_response();
    };
    let committed = tokio::task::spawn_blocking(job.cover_blocking(move || {
        let _maintenance = maintenance;
        let request = AuthKeyEnrollment {
            username: &target.username,
            algorithm: record.algorithm,
            public_key: &public_key,
            label: &record.label,
            actor: &actor,
        };
        user_dir.enroll_auth_key_at_epoch(request, record.credential_epoch, now_ns)
    }))
    .await;
    let error = match committed {
        Ok(Ok(outcome)) => {
            return DbResponse::AuthKeyAdded {
                user: Some(stored_user),
                key: outcome.key.to_view(),
            };
        }
        Ok(Err(e)) => e,
        Err(_) => {
            return crate::db_handler::db_error_response("internal_error", "key enrollment failed");
        }
    };
    match error {
        AuthKeyEnrollError::CredentialsChanged => crate::db_handler::db_error_response(
            "conflicting_binding",
            "account credentials changed during enrollment",
        ),
        AuthKeyEnrollError::Directory(Error::UserNotFound) => {
            crate::db_handler::db_error_response("not_found", "unknown user")
        }
        AuthKeyEnrollError::Directory(Error::InvalidInput(_) | Error::InvalidUsername(_)) => {
            crate::db_handler::db_error_response(
                "validation",
                "enrollment refused by directory policy",
            )
        }
        AuthKeyEnrollError::Directory(_) => {
            crate::db_handler::db_error_response("internal_error", "key enrollment failed")
        }
    }
}

/// Revoke one authentication key. The directory's session fence ends the
/// sessions opened with it, also when the write only may have landed, on the
/// same blocking thread, so a dropped request cannot split them.
pub(crate) async fn revoke_auth_key(
    ctx: KeyAdminContext<'_>,
    maintenance: Option<WriterDrainGuard>,
    for_user: Option<String>,
    kid: String,
) -> DbResponse {
    let now_ns = match UnixNanos::try_now() {
        Ok(now) => now.0,
        Err(_) => {
            return crate::db_handler::db_error_response("internal_error", "clock unavailable");
        }
    };
    let prepared = match prepare(&ctx, for_user.as_deref(), KeyAdminAction::Revoke, now_ns) {
        Ok(p) => p,
        Err(response) => return *response,
    };
    let admin = prepared.admin;
    let target = prepared.target;

    // Existence pre-check (a malformed kid reads as absent).
    match admin.user_dir.lookup_auth_key(&target.user_id, &kid) {
        Ok(Some(_)) => {}
        Ok(None) => {
            return crate::db_handler::db_error_response("not_found", "unknown authentication key");
        }
        Err(e) => return map_dir_error(&e),
    }

    let stored_user = target.username.clone();
    let actor = actor_string(ctx.session);
    let user_dir = Arc::clone(&admin.user_dir);
    let revoked_kid = kid.clone();
    let Some(job) = user_dir
        .background_jobs()
        .try_start(JobKind::DirectoryWrite)
    else {
        return server_busy_response();
    };
    let committed = tokio::task::spawn_blocking(job.cover_blocking(move || {
        let _maintenance = maintenance;
        user_dir.revoke_auth_key(&target.username, &revoked_kid, &actor, now_ns)
    }))
    .await;

    match committed {
        Ok(Ok(_)) => DbResponse::AuthKeyRevoked {
            user: Some(stored_user),
            kid,
        },
        Ok(Err(AuthKeyRevokeError::LastRecoveryCredential)) => {
            crate::db_handler::db_error_response(
                "validation",
                "cannot revoke the last usable recovery credential",
            )
        }
        Ok(Err(AuthKeyRevokeError::Directory(Error::UserNotFound))) => {
            crate::db_handler::db_error_response("not_found", "unknown user")
        }
        Ok(Err(AuthKeyRevokeError::Directory(
            Error::InvalidInput(_) | Error::InvalidUsername(_),
        ))) => crate::db_handler::db_error_response(
            "validation",
            "revocation refused by directory policy",
        ),
        Ok(Err(AuthKeyRevokeError::Directory(_))) | Err(_) => {
            crate::db_handler::db_error_response("internal_error", "key revocation failed")
        }
    }
}
