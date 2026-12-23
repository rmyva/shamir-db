//! Dispatch of `Logout` and `KickSessions`.

use shamir_connect::server::session::Session;
use shamir_query_types::wire::{DbRequest, DbResponse};

use super::kick::kick_sessions;
use super::logout::logout;
use crate::engine::db_handler::handler::ShamirDbHandler;

/// `request_canonical` is the signed form of the request, when it has one.
pub(crate) fn dispatch_session_end(
    handler: &ShamirDbHandler,
    session: &Session,
    request: DbRequest,
    request_canonical: Option<Vec<u8>>,
) -> DbResponse {
    match request {
        DbRequest::Logout { other_sessions } => logout(handler, session, other_sessions),
        DbRequest::KickSessions {
            user,
            session: target,
            hmac,
        } => kick_sessions(handler, session, &user, target, hmac, request_canonical),
        _ => crate::db_handler::db_error_response("internal_error", "session-end dispatch"),
    }
}
