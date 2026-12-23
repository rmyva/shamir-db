//! Builders for the session-ending requests (`Logout` id 32, `KickSessions`
//! id 33).

use shamir_query_types::wire::DbRequest;

/// End the caller's own session, and with `other_sessions` every other session
/// of the same user. The server answers, then closes the connection.
pub fn logout(other_sessions: bool) -> DbRequest {
    DbRequest::Logout { other_sessions }
}

/// Builder for [`DbRequest::KickSessions`] (superuser only). The `hmac` tag is
/// left empty: the client that sends the request signs it.
#[derive(Clone, Debug)]
pub struct KickSessions {
    user: String,
    session: Option<u64>,
}

/// End every session of `user`.
pub fn kick_sessions(user: impl Into<String>) -> KickSessions {
    KickSessions {
        user: user.into(),
        session: None,
    }
}

impl KickSessions {
    /// End only the session that `ListActivity` shows with this
    /// `session_handle`.
    pub fn session(mut self, session_handle: u64) -> Self {
        self.session = Some(session_handle);
        self
    }

    /// Build the wire request.
    pub fn build(self) -> DbRequest {
        DbRequest::KickSessions {
            user: self.user,
            session: self.session,
            hmac: None,
        }
    }
}
