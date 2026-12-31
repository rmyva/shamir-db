//! What a request may leave on the server when it is refused. Places in the
//! server are shortened as in `codes.rs`.

use super::codes::{
    precedes, ACTIVATION, AFTER, BEFORE, BEFORE_COMMIT, BEFORE_IN_TRANSACTION,
    BEFORE_WITHOUT_MIGRATION, IN_DOUBT, MIGRATION,
};
use super::deed::{
    ENDING_REQUESTS, OPENING_REQUESTS, READING_REQUESTS, REPEATABLE_REQUESTS, SPENT_REQUESTS,
};
use super::{Body, Deed, Operation, Outcome};
use crate::wire::{DbRequest, WireFaultCode as Code};

/// How a request takes effect, which decides what its refusal proves.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Reach {
    /// It changes nothing.
    #[default]
    Nothing,
    /// Whatever refuses it, nothing is left. Its writes wait for the commit,
    /// which is a request of its own (`db_handler/repo_admin/tx_handlers.rs`,
    /// `tx_execute_inner`), or it only starts subscriptions, and a refusal ends
    /// them (`db_handler/handlers/subscribe_handler.rs`).
    Held,
    /// One transaction, or a request that stores nothing.
    Whole,
    /// One operation or request, by its name, that is no transaction.
    Alone(&'static str),
    /// The commit of an open transaction.
    Commit,
    /// Operation by operation.
    Steps,
}

/// What a request may leave behind.
#[derive(Debug, Clone, Copy, Default)]
pub struct Effects {
    reach: Reach,
    /// Done twice it does no more than once.
    repeatable: bool,
    changes: bool,
    in_tx: bool,
    administers: bool,
    migrates: bool,
    /// A function runs in it, which sends requests of its own.
    calls: bool,
    /// Subscriptions start when its writes are committed.
    activates: bool,
}

impl Effects {
    pub fn of(request: &DbRequest) -> Self {
        match request {
            DbRequest::Execute { batch, .. } => Self::of_batch(&Body::of(batch), false),
            DbRequest::TxExecute { batch, .. } => Self::of_batch(&Body::of(batch), true),
            other => Self::of_request(name_of(other)),
        }
    }

    /// Of a request that is no batch, by its name on the wire.
    pub fn of_request(op: &'static str) -> Self {
        let repeatable = REPEATABLE_REQUESTS.contains(&op);
        let opens = OPENING_REQUESTS.contains(&op);
        let reach = if READING_REQUESTS.contains(&op) {
            Reach::Nothing
        } else if op == "tx_commit" {
            Reach::Commit
        } else if repeatable || opens || ENDING_REQUESTS.contains(&op) {
            Reach::Whole
        } else {
            Reach::Alone(op)
        };
        let repeatable = repeatable || reach == Reach::Nothing;
        Self {
            reach,
            repeatable,
            changes: !repeatable && !opens,
            ..Self::default()
        }
    }

    /// Of a batch, `in_tx` when it runs in a transaction that is open.
    pub fn of_batch(body: &Body, in_tx: bool) -> Self {
        let has = |name: &str| body.any(&|op, _| op == name);
        let changes = body.any(&|_, deed| matches!(deed, Deed::Writes | Deed::Administers));
        Self {
            reach: reach_of(body, in_tx),
            repeatable: !changes,
            changes,
            in_tx,
            administers: body.administers(),
            migrates: has(MIGRATION),
            calls: has("call"),
            activates: has("subscribe") && !body.only_subscribes(),
        }
    }

    /// Whether the request changes something, and done twice perhaps more than
    /// once. One that only opens a transaction or a cursor does not.
    pub fn changes(&self) -> bool {
        self.changes
    }

    /// Whether done twice it does no more than once.
    pub fn is_repeatable(&self) -> bool {
        self.repeatable
    }

    /// Whether an operation of the batch commits on its own, in a transaction
    /// too.
    pub fn administers(&self) -> bool {
        self.administers
    }

    /// After a refusal. Only the static check of the scopes names the operation
    /// it refused. `None` is a code this version does not know.
    pub fn refused(&self, code: Option<Code>, names_operation: bool) -> Outcome {
        self.refused_with_scope_marker(code, names_operation, false)
    }

    /// As [`Self::refused`], with positive evidence that a dictionary fence
    /// came from the outer server scope check. Older servers and inner calls
    /// do not carry this marker, so they stay conservative.
    pub fn refused_with_scope_marker(
        &self,
        code: Option<Code>,
        names_operation: bool,
        outer_scope_fence: bool,
    ) -> Outcome {
        let Some(code) = code else {
            return self.without_reply();
        };
        let nothing_left = if code == Code::DictionaryMismatch && self.calls && !outer_scope_fence {
            // An older server may forward a function's inner fence verbatim.
            false
        } else {
            match (self.reach, code) {
                (Reach::Nothing, _) => true,
                // One write is behind it, and all of the request is that write.
                (Reach::Whole | Reach::Commit, Code::WriteCommittedVisibilityPending)
                    if !self.activates =>
                {
                    return Outcome::Applied;
                }
                (_, Code::WriteCommittedVisibilityPending) => false,
                (Reach::Held, _) => true,
                (Reach::Whole, _) => {
                    !(IN_DOUBT.contains(&code)
                        || AFTER.contains(&code)
                        || (self.activates && ACTIVATION.contains(&code)))
                }
                (Reach::Commit, _) => BEFORE_COMMIT.contains(&code),
                (Reach::Alone(op), _) => {
                    self.is_before_all(code, names_operation, outer_scope_fence)
                        || precedes(op, code)
                }
                (Reach::Steps, _) => self.is_before_all(code, names_operation, outer_scope_fence),
            }
        };
        if nothing_left {
            Outcome::NotApplied
        } else {
            Outcome::Unknown
        }
    }

    /// Whether `code` is only given before the first operation of the batch.
    fn is_before_all(&self, code: Code, names_operation: bool, outer_scope_fence: bool) -> bool {
        match code {
            // Without the operation it comes from one that ran in its turn
            // (`engine/shamir-engine/src/query/batch/control/scope_fence/preflight.rs`).
            Code::UnknownRepoScope => names_operation,
            // Also given in turn to an administrative write and to a function
            // (`execute/admin_db/schema_migration/fence.rs`,
            // `maintenance_fence_refusal`; `execute/repo_admin/db_execute.rs`).
            Code::SchemaMigrationInProgress | Code::SchemaMigrationInDoubt | Code::UnknownDb => {
                !(self.migrates || self.administers || self.calls)
            }
            Code::DictionaryMismatch => outer_scope_fence || !self.calls,
            code => {
                BEFORE.contains(&code)
                    || (!self.migrates && BEFORE_WITHOUT_MIGRATION.contains(&code))
                    || (self.in_tx && BEFORE_IN_TRANSACTION.contains(&code))
            }
        }
    }

    /// After a transaction that was rolled back.
    pub fn aborted(&self, code: Option<Code>) -> Outcome {
        let in_doubt = [
            Code::WalOutcomeUnknown,
            Code::WriteCommittedVisibilityPending,
        ];
        if self.administers || code.is_some_and(|code| in_doubt.contains(&code)) {
            Outcome::Unknown
        } else {
            Outcome::NotApplied
        }
    }

    /// When there is no reply that could be read.
    pub fn without_reply(&self) -> Outcome {
        if self.reach == Reach::Nothing {
            Outcome::NotApplied
        } else {
            Outcome::Unknown
        }
    }

    /// Whether the request carried a proof or challenge that can be used only
    /// once: as it is, it is never tried again.
    pub fn spends_challenge(&self) -> bool {
        matches!(self.reach, Reach::Alone(op) if SPENT_REQUESTS.contains(&op))
    }

    /// Whether the same request can be sent again after `code`, a refusal that
    /// passes, with nothing else done for it.
    pub fn stays_valid(&self, code: Code) -> bool {
        match self.reach {
            // The transaction is over, or the commit is refused again.
            Reach::Commit => false,
            _ if self.spends_challenge() => false,
            // A write may have been staged before the refusal, also when a busy
            // validator gave it. Then the transaction can only be rolled back.
            Reach::Nothing if self.in_tx => code == Code::ServerBusy,
            _ => !self.in_tx,
        }
    }
}

fn reach_of(body: &Body, in_tx: bool) -> Reach {
    if !body.any(&|_, deed| deed != Deed::Reads) {
        return Reach::Nothing;
    }
    if body.only_subscribes() {
        return Reach::Held;
    }
    if !body.administers() {
        if in_tx {
            return Reach::Held;
        }
        if body.transactional {
            return Reach::Whole;
        }
    }
    let [only] = body.operations.as_slice() else {
        return Reach::Steps;
    };
    match only {
        Operation::Batch(body) => reach_of(body, in_tx),
        Operation::Loop(_) => Reach::Steps,
        // It may write more than once.
        Operation::One("call", _) => Reach::Steps,
        Operation::One(_, Deed::Writes) => Reach::Whole,
        Operation::One(name, _) => Reach::Alone(name),
    }
}

/// The name of a request on the wire, the member `op` of the named form.
fn name_of(request: &DbRequest) -> &'static str {
    match request {
        DbRequest::Ping => "ping",
        DbRequest::WaitForVisibility { .. } => "wait_for_visibility",
        DbRequest::Execute { .. } => "execute",
        DbRequest::CreateScramUser { .. } => "create_scram_user",
        DbRequest::TxBegin { .. } => "tx_begin",
        DbRequest::TxExecute { .. } => "tx_execute",
        DbRequest::TxCommit { .. } => "tx_commit",
        DbRequest::TxRollback { .. } => "tx_rollback",
        DbRequest::Repl(_) => "repl",
        DbRequest::ChangePasswordChallenge { .. } => "change_password_challenge",
        DbRequest::ChangePasswordVerify(_) => "change_password_verify",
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
        DbRequest::OpenRestSession { .. } => "open_rest_session",
        DbRequest::IssueRestNonces { .. } => "issue_rest_nonces",
    }
}
