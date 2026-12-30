//! Narrow builders for top-level administration requests.
//!
//! This is a deliberate exception to the crate's no-`DbRequest`/no-hand-
//! assembled-wire rule: without these helpers callers must hand-assemble
//! request literals, contrary to the query-builder-only rule.

#![warn(missing_docs)]

pub mod auth_key;
mod cancel;
mod list_activity;
mod operator_state;
mod session;
mod shape_stats;

pub use cancel::{cancel_cursor_admin, cancel_request, cancel_tx};
pub use list_activity::{list_activity, read_audit, read_log, server_metrics};
pub use operator_state::{get_record, status};
pub use session::{issue_rest_nonces, kick_sessions, logout, open_rest_session, KickSessions};
pub use shape_stats::{list_shape_stats, reset_shape_stats};
