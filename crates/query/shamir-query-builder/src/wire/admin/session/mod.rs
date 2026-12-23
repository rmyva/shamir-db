//! Requests about the session itself: logout, kick and the REST session.

mod rest_session;
mod session_end;

pub use rest_session::{issue_rest_nonces, open_rest_session};
pub use session_end::{kick_sessions, logout, KickSessions};
