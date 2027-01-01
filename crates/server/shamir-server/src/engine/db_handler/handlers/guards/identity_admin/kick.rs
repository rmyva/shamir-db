//! `KickSessions`: a superuser ends a user's sessions.

use shamir_connect::common::handle::SessionIdentity;
use shamir_connect::common::username::NormalizedUsername;
use shamir_connect::server::admin::UserDirectory as _;
use shamir_connect::server::session::Session;
use shamir_query_types::hmac as canon;
use shamir_query_types::wire::{DbResponse, SessionsEnded};

use crate::db_handler::db_error_response;
use crate::engine::db_handler::handler::ShamirDbHandler;
use crate::engine::db_handler::repo_audit::enqueue_session_end_audit;

/// The connected session of `user_id` that `ListActivity` shows as `handle`.
fn session_by_activity_handle(
    handler: &ShamirDbHandler,
    user_id: &[u8; 16],
    handle: u64,
) -> Option<SessionIdentity> {
    let store = handler.session_store.as_deref()?;
    store
        .snapshot_by_user(user_id)
        .into_iter()
        .find(|sid| {
            store
                .peek(sid)
                .is_some_and(|session| session.activity_handle() == handle)
        })
        .map(SessionIdentity::from_bytes)
}

/// Superuser and HMAC gates in the order of the neighbouring account
/// operations, then end all sessions of `user`, or the one named by `target`.
pub(super) fn kick_sessions(
    handler: &ShamirDbHandler,
    session: &Session,
    user: &str,
    target: Option<u64>,
    hmac: Option<String>,
    request_canonical: Option<Vec<u8>>,
) -> DbResponse {
    if !session.permissions.is_superuser {
        return db_error_response("permission_denied", "kick_sessions requires superuser");
    }
    let Some(canonical) = request_canonical else {
        return db_error_response(
            "hmac_required",
            "missing canonical encoding for required request",
        );
    };
    let Some(tag) = hmac else {
        return db_error_response("hmac_required", "kick_sessions missing `hmac` field");
    };
    if !canon::verify_tag_hex(&session.hmac_key(), &canonical, &tag) {
        return db_error_response(
            "hmac_mismatch",
            "kick_sessions `hmac` does not match canonical input",
        );
    }
    let Some(admin) = handler.admin.as_ref() else {
        return db_error_response(
            "not_supported",
            "handler built without AdminGlue (no user_dir)",
        );
    };
    if NormalizedUsername::from_raw(user).is_err() {
        return db_error_response("validation", "invalid target username");
    }
    let Ok(Some(stored)) = admin.user_dir.stored_name(user) else {
        return db_error_response("not_found", "unknown user");
    };
    let Some(user_id) = admin.user_dir.user_id(&stored) else {
        return db_error_response("not_found", "unknown user");
    };
    let cut = handler.session_cut();
    let targets = match target {
        None => cut.sessions_of(&user_id),
        Some(handle) => match session_by_activity_handle(handler, &user_id, handle) {
            Some(identity) => vec![identity],
            None => return db_error_response("not_found", "unknown session of this user"),
        },
    };
    let mut count = 0;
    for identity in targets {
        if cut.end(&identity) {
            count += 1;
        }
    }
    if let Some(audit) = &handler.audit {
        drop(enqueue_session_end_audit(
            &handler.cancel_refusal_audit,
            audit,
            session,
            "kick_sessions",
            stored.as_str(),
            target,
            count,
        ));
    }
    DbResponse::SessionsEnded(SessionsEnded {
        user: Some(stored),
        count,
    })
}
