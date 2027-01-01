//! What one operation or request does, by its name on the wire.

use super::codes::MIGRATION;

/// Requests that change nothing.
pub const READING_REQUESTS: &[&str] = &[
    "ping",
    "wait_for_visibility",
    "status",
    "get_record",
    "list_auth_keys",
    "get_ddl_op_status",
];

/// Requests that do no more when they are sent twice. Like the next two lists
/// they store nothing: what they open or end is in the memory of the server.
pub const REPEATABLE_REQUESTS: &[&str] = &[
    "cancel_cursor",
    "tx_rollback",
    "repl",
    "open_rest_session",
    "issue_rest_nonces",
];

/// Requests that open something for the caller, or read on in it.
pub const OPENING_REQUESTS: &[&str] = &[
    "tx_begin",
    "create_cursor",
    "fetch_next",
    "change_password_challenge",
    "begin_auth_key_enrollment",
];

pub const ENDING_REQUESTS: &[&str] = &["logout", "kick_sessions"];

/// Requests with a challenge, which the first try uses up.
pub const SPENT_REQUESTS: &[&str] = &["change_password_verify", "add_auth_key"];

pub const READS: &[&str] = &[
    "from",
    "list",
    "access_tree",
    "describe_function",
    "export_function",
    "check_function",
    "describe_table",
    "describe_repo",
    "get_table_schema",
    "get_buffer_config",
    "list_validators",
    "changes_since",
    "list_activity",
    "list_shape_stats",
    "read_log",
    "read_audit",
    "server_metrics",
    "backup_status",
    "export_status",
    "list_publications",
    "list_subscriptions",
    "replication_status",
    "list_journal_holds",
    "interner_dump",
];

pub const REPEATABLE: &[&str] = &[
    "interner_touch",
    "cancel_request",
    "cancel_tx",
    "cancel_cursor_admin",
];

/// Operations on records. A transaction holds them back until its commit.
pub const WRITES: &[&str] = &[
    "insert_into",
    "update",
    "set",
    "delete_from",
    "call",
    "subscribe",
    "unsubscribe",
];

/// What one operation does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Deed {
    Reads,
    /// It changes something, and done twice no more than once.
    Repeats,
    Writes,
    /// An administrative write: it commits on its own, in a transaction too.
    Administers,
}

impl Deed {
    /// Of an operation that is no nested body. `migration` is the `operation`
    /// of an `application_schema`.
    pub fn of(op: &str, migration: Option<&str>) -> Self {
        if op == MIGRATION {
            match migration {
                Some("application_schema_plan" | "application_schema_status") => Self::Reads,
                _ => Self::Administers,
            }
        } else if READS.contains(&op) {
            Self::Reads
        } else if REPEATABLE.contains(&op) {
            Self::Repeats
        } else if WRITES.contains(&op) {
            Self::Writes
        } else {
            Self::Administers
        }
    }
}
