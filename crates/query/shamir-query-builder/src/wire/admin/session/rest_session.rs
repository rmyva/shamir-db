//! REST session requests, sent over an authenticated control connection.

use shamir_query_types::wire::DbRequest;

/// Open the REST session for the HTTPS `authority` (`host[:port]`) the
/// client will dial; replies `RestSessionOpened`.
pub fn open_rest_session(authority: impl Into<String>) -> DbRequest {
    DbRequest::OpenRestSession {
        authority: authority.into(),
    }
}

/// Ask for `count` one-use REST nonces; replies `RestNoncesIssued`.
pub fn issue_rest_nonces(count: u32) -> DbRequest {
    DbRequest::IssueRestNonces { count }
}
