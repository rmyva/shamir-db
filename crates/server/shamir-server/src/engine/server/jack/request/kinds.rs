//! What the listener knows of a request by its kind: its name in the log,
//! whether it can change anything, and what it cannot carry.

use shamir_query_types::batch::{BatchOp, BatchRequest, BatchTreeVisitor};
use shamir_query_types::wire::DbRequest;

/// The name of the request in logs and in the audit.
pub(super) fn operation(request: &DbRequest) -> &'static str {
    match request {
        DbRequest::Ping => "ping",
        DbRequest::WaitForVisibility { .. } => "wait_for_visibility",
        DbRequest::Execute { .. } => "execute",
        DbRequest::CreateScramUser { .. } => "create_scram_user",
        DbRequest::TxBegin { .. } => "tx_begin",
        DbRequest::TxExecute { .. } => "tx_execute",
        DbRequest::TxCommit { .. } => "tx_commit",
        DbRequest::TxRollback { .. } => "tx_rollback",
        DbRequest::SetSuperuser { .. } => "set_superuser",
        DbRequest::SetReplicator { .. } => "set_replicator",
        DbRequest::CreateCursor { .. } => "create_cursor",
        DbRequest::FetchNext { .. } => "fetch_next",
        DbRequest::CancelCursor { .. } => "cancel_cursor",
        DbRequest::GetDdlOpStatus { .. } => "get_ddl_op_status",
        DbRequest::Status => "status",
        DbRequest::GetRecord { .. } => "get_record",
        DbRequest::ListAuthKeys { .. } => "list_auth_keys",
        DbRequest::BeginAuthKeyEnrollment { .. } => "begin_auth_key_enrollment",
        DbRequest::AddAuthKey { .. } => "add_auth_key",
        DbRequest::RevokeAuthKey { .. } => "revoke_auth_key",
        DbRequest::Logout { .. } => "logout",
        DbRequest::KickSessions { .. } => "kick_sessions",
        _ => "other",
    }
}

/// Whether sending the request twice could do something twice. A request this
/// list does not know counts as one that can.
pub(super) fn may_change(request: &DbRequest) -> bool {
    match request {
        DbRequest::Execute { batch, .. } | DbRequest::TxExecute { batch, .. } => {
            BatchTreeVisitor::new(&batch.queries).any(|visit| visit.entry.op.is_write())
        }
        DbRequest::Ping
        | DbRequest::WaitForVisibility { .. }
        | DbRequest::TxBegin { .. }
        | DbRequest::TxRollback { .. }
        | DbRequest::CreateCursor { .. }
        | DbRequest::FetchNext { .. }
        | DbRequest::CancelCursor { .. }
        | DbRequest::GetDdlOpStatus { .. }
        | DbRequest::Status
        | DbRequest::GetRecord { .. }
        | DbRequest::ListAuthKeys { .. }
        | DbRequest::BeginAuthKeyEnrollment { .. } => false,
        _ => true,
    }
}

const SUBSCRIPTION: &str = "a subscription needs an open connection, and a mcp-jack request has \
     none: poll the changes with the operation `changes_since`";
const EXPORT: &str = "an export ends with the connection that started it, and a mcp-jack request \
     has none: start it from the shell or a client with a connection";
const REPLICATION: &str = "a follower pulls the replication stream over TCP or WebSocket; read \
     single changes with the operation `changes_since`";
const PASSWORD: &str = "a password is changed in a session that was opened with it: use the shell \
     or a client that logs in with user and password";
const REST: &str = "a REST session belongs to a client with a connection; over mcp-jack each \
     request is signed by itself, so send the request here";
const UNKNOWN: &str = "this request is not carried over mcp-jack: use a client with a connection";

/// Why the listener does not carry the request, with the way out; `None` for
/// one it does.
pub(super) fn excluded(request: &DbRequest) -> Option<&'static str> {
    match request {
        DbRequest::Execute { batch, .. } | DbRequest::TxExecute { batch, .. } => {
            excluded_operation(batch)
        }
        DbRequest::Repl(_) => Some(REPLICATION),
        DbRequest::ChangePasswordChallenge { .. } | DbRequest::ChangePasswordVerify(_) => {
            Some(PASSWORD)
        }
        DbRequest::OpenRestSession { .. } | DbRequest::IssueRestNonces { .. } => Some(REST),
        DbRequest::Ping
        | DbRequest::WaitForVisibility { .. }
        | DbRequest::CreateScramUser { .. }
        | DbRequest::TxBegin { .. }
        | DbRequest::TxCommit { .. }
        | DbRequest::TxRollback { .. }
        | DbRequest::SetSuperuser { .. }
        | DbRequest::SetReplicator { .. }
        | DbRequest::CreateCursor { .. }
        | DbRequest::FetchNext { .. }
        | DbRequest::CancelCursor { .. }
        | DbRequest::GetDdlOpStatus { .. }
        | DbRequest::Status
        | DbRequest::GetRecord { .. }
        | DbRequest::ListAuthKeys { .. }
        | DbRequest::BeginAuthKeyEnrollment { .. }
        | DbRequest::AddAuthKey { .. }
        | DbRequest::RevokeAuthKey { .. }
        | DbRequest::Logout { .. }
        | DbRequest::KickSessions { .. } => None,
        // `DbRequest` is `#[non_exhaustive]`: a new request is refused until
        // someone decides.
        _ => Some(UNKNOWN),
    }
}

fn excluded_operation(batch: &BatchRequest) -> Option<&'static str> {
    BatchTreeVisitor::new(&batch.queries).find_map(|visit| match &visit.entry.op {
        BatchOp::Subscribe(_) | BatchOp::Unsubscribe(_) => Some(SUBSCRIPTION),
        BatchOp::StartExport(_) => Some(EXPORT),
        _ => None,
    })
}
