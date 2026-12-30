//! What the listener knows of a request by its kind: its name in the log,
//! whether it can change anything, and what it cannot carry.

use shamir_query_named::Outcome;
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

/// What is left of the request when its transaction is rolled back or its cursor
/// closed. Operations on records wait for the commit. All others that change
/// something take effect at once, in a transaction too, and stay.
pub(in crate::engine::server::jack) fn left_when_ended(request: &DbRequest) -> Outcome {
    let DbRequest::TxExecute { batch, .. } = request else {
        return Outcome::NotApplied;
    };
    let stays = BatchTreeVisitor::new(&batch.queries).any(|visit| {
        let op = &visit.entry.op;
        let waits = matches!(
            op,
            BatchOp::Insert(_)
                | BatchOp::Update(_)
                | BatchOp::Set(_)
                | BatchOp::Delete(_)
                | BatchOp::Call(_)
        );
        visit.body_depth().is_none() && op.is_write() && !waits
    });
    if stays {
        Outcome::Unknown
    } else {
        Outcome::NotApplied
    }
}

/// Whether the request may be sent once more after `dictionary_mismatch`.
///
/// Nothing of it has run then. The server gives this code where it compares the
/// declared dictionaries with the live ones, before the first operation:
/// `scope_fence::preflight` and `PinnedRepos::bind` for a batch, `resolve_repo`
/// for a cursor and a point read. A repository that is replaced later is
/// `repository_replaced`. There is one other source: a function whose own
/// database request got the code passes it on, after the function and the
/// operations before it have written. So a batch is repeated only when all its
/// operations are plain reads and writes of records; one that calls a function,
/// has steps of its own or defines something is not. A transaction is bound to
/// the repository that is gone, so its batch is not repeated either. The replies
/// read the code by the same rule: `Effects::is_before_all` in
/// `shamir-query-named` calls it `not_applied` only without a call.
pub(in crate::engine::server::jack) fn may_repeat(request: &DbRequest) -> bool {
    match request {
        DbRequest::Execute { batch, .. } => batch.queries.values().all(|entry| {
            matches!(
                entry.op,
                BatchOp::Read(_)
                    | BatchOp::Insert(_)
                    | BatchOp::Update(_)
                    | BatchOp::Set(_)
                    | BatchOp::Delete(_)
            )
        }),
        DbRequest::CreateCursor { .. } | DbRequest::GetRecord { .. } => true,
        _ => false,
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
/// Said instead of "requires a fresh primary login", which a caller without a
/// connection cannot act on.
pub(super) const NEW_LOGIN: &str = "login keys are administered only within 5 minutes after the \
     login: send `logout`, then this request again, which opens a new session";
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
