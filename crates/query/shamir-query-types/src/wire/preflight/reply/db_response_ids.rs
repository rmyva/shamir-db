//! Fixed numeric response IDs for the hand-written `DbResponse` wire
//! codec (FK1 §A.15) and, later, the slot manifest.
//!
//! IDs `7`–`10` are permanently reserved tombstones (retired token
//! responses) and must never be reused.

/// Reply to [`crate::wire::db_message::DbRequest::Ping`].
pub(crate) const PONG: u64 = 0;
/// Settlement observation.
pub(crate) const VISIBILITY_OBSERVED: u64 = 1;
/// Structured read-wait failure.
pub(crate) const AS_OF_VISIBILITY_TIMEOUT: u64 = 2;
/// Successful batch execution.
pub(crate) const BATCH: u64 = 3;
/// Successful SCRAM user creation.
pub(crate) const USER_CREATED: u64 = 4;
/// Superuser flag set.
pub(crate) const SUPERUSER_SET: u64 = 5;
/// Replicator flag set.
pub(crate) const REPLICATOR_SET: u64 = 6;
/// Reserved tombstone — retired token response, never reuse.
pub(crate) const RESERVED_API_TOKEN_CREATED: u64 = 7;
/// Reserved tombstone — retired token response, never reuse.
pub(crate) const RESERVED_API_TOKENS_LISTED: u64 = 8;
/// Reserved tombstone — retired token response, never reuse.
pub(crate) const RESERVED_API_TOKEN_REVOKED: u64 = 9;
/// Reserved tombstone — retired token response, never reuse.
pub(crate) const RESERVED_API_USER_TOKENS_REVOKED: u64 = 10;
/// Operator activity page.
pub(crate) const ACTIVITY_PAGE: u64 = 11;
/// Shape statistics page.
pub(crate) const SHAPE_STATS_PAGE: u64 = 12;
/// Shape statistics reset.
pub(crate) const SHAPE_STATS_RESET: u64 = 13;
/// Flat typed error response.
pub(crate) const ERROR: u64 = 14;
/// Interactive transaction opened.
pub(crate) const TX_OPENED: u64 = 15;
/// Batch run inside an open transaction.
pub(crate) const TX_BATCH: u64 = 16;
/// Transaction committed.
pub(crate) const TX_COMMITTED: u64 = 17;
/// Transaction rolled back.
pub(crate) const TX_ROLLED_BACK: u64 = 18;
/// Privileged replication reply.
pub(crate) const REPL: u64 = 19;
/// Change-password challenge.
pub(crate) const CHANGE_PASSWORD_CHALLENGE: u64 = 20;
/// Change-password success.
pub(crate) const CHANGE_PASSWORD_OK: u64 = 21;
/// Server-side cursor page.
pub(crate) const CURSOR_PAGE: u64 = 22;
/// Cursor closed.
pub(crate) const CURSOR_CLOSED: u64 = 23;
/// DDL operation status.
pub(crate) const DDL_OP_STATUS: u64 = 24;
/// Cancellation outcome.
pub(crate) const CANCEL_OUTCOME: u64 = 25;
/// Operator status snapshot.
pub(crate) const STATUS: u64 = 26;
/// Exact-key record read.
pub(crate) const RECORD: u64 = 27;
/// Authentication-key listing.
pub(crate) const AUTH_KEYS_LISTED: u64 = 28;
/// Enrollment challenge issued.
pub(crate) const AUTH_KEY_ENROLLMENT_CHALLENGE: u64 = 29;
/// Authentication key enrolled.
pub(crate) const AUTH_KEY_ADDED: u64 = 30;
/// Authentication key revoked.
pub(crate) const AUTH_KEY_REVOKED: u64 = 31;
/// Logout / kick reply.
pub(crate) const SESSIONS_ENDED: u64 = 32;
/// REST session opened.
pub(crate) const REST_SESSION_OPENED: u64 = 33;
/// REST nonces issued.
pub(crate) const REST_NONCES_ISSUED: u64 = 34;
/// Lines of the server log.
pub(crate) const READ_LOG: u64 = 35;
/// Records of the audit log.
pub(crate) const READ_AUDIT: u64 = 36;
/// Metrics of the server.
pub(crate) const SERVER_METRICS: u64 = 37;
