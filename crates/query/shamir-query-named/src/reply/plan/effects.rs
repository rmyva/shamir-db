//! What a request may leave on the server when it is refused. The operations are
//! told apart as in `repeatable.ts`. The outcome is not: what is no transaction
//! left nothing only by a code of `codes.rs`, and where the clients say so on
//! less, it is unknown here. Places in the server are shortened as there.

use shamir_query_types::wire::WireFaultCode as Code;

use super::codes::{
    precedes, ACTIVATION, AFTER, BEFORE, BEFORE_COMMIT, BEFORE_IN_TRANSACTION,
    BEFORE_WITHOUT_MIGRATION, IN_DOUBT, MIGRATION, RETRYABLE,
};
use super::{BodyPlan, OpKind};
use crate::reply::Outcome;

/// Requests that change nothing.
const READING_REQUESTS: [&str; 6] = [
    "ping",
    "wait_for_visibility",
    "status",
    "get_record",
    "list_auth_keys",
    "get_ddl_op_status",
];

/// Requests that do no more when they are sent twice. Like the next two lists
/// they store nothing: what they open or end is in the memory of the server.
const REPEATABLE_REQUESTS: [&str; 5] = [
    "cancel_cursor",
    "tx_rollback",
    "repl",
    "open_rest_session",
    "issue_rest_nonces",
];

/// Requests that open something for the caller, or read on in it.
const OPENING_REQUESTS: [&str; 5] = [
    "tx_begin",
    "create_cursor",
    "fetch_next",
    "change_password_challenge",
    "begin_auth_key_enrollment",
];

const ENDING_REQUESTS: [&str; 2] = ["logout", "kick_sessions"];

/// Requests with a challenge, which the first try uses up.
const SPENT_REQUESTS: [&str; 2] = ["change_password_verify", "add_auth_key"];

const READS: [&str; 24] = [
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

const REPEATABLE: [&str; 4] = [
    "interner_touch",
    "cancel_request",
    "cancel_tx",
    "cancel_cursor_admin",
];

/// Operations on records. A transaction holds them back until its commit.
const WRITES: [&str; 7] = [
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
pub(crate) enum Deed {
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
    pub(crate) fn of(op: &str, migration: Option<&str>) -> Self {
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
pub(crate) struct Effects {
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
    /// Of a request that is no batch.
    pub(crate) fn of_request(op: &'static str) -> Self {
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
    pub(crate) fn of_batch(body: &BodyPlan, in_tx: bool) -> Self {
        let has = |name: &str| any(body, &|op, _| op == name);
        let changes = any(body, &|_, deed| {
            matches!(deed, Deed::Writes | Deed::Administers)
        });
        Self {
            reach: reach_of(body, in_tx),
            repeatable: !changes,
            changes,
            in_tx,
            administers: administers(body),
            migrates: has(MIGRATION),
            calls: has("call"),
            activates: has("subscribe") && !only_subscribes(body),
        }
    }

    /// Whether the request changes something, and done twice perhaps more than
    /// once. One that only opens a transaction or a cursor does not.
    pub(crate) fn changes(&self) -> bool {
        self.changes
    }

    /// Whether an operation of the batch commits on its own, in a transaction
    /// too.
    pub(crate) fn administers(&self) -> bool {
        self.administers
    }

    /// After a refusal. Only the static check of the scopes names the operation
    /// it refused. `None` is a code this version does not know.
    pub(in crate::reply) fn refused(&self, code: Option<Code>, names_operation: bool) -> Outcome {
        let Some(code) = code else {
            return if self.reach == Reach::Nothing {
                Outcome::NotApplied
            } else {
                Outcome::Unknown
            };
        };
        let nothing_left = match (self.reach, code) {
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
                self.is_before_all(code, names_operation) || precedes(op, code)
            }
            (Reach::Steps, _) => self.is_before_all(code, names_operation),
        };
        if nothing_left {
            Outcome::NotApplied
        } else {
            Outcome::Unknown
        }
    }

    /// Whether `code` is only given before the first operation of the batch.
    fn is_before_all(&self, code: Code, names_operation: bool) -> bool {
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
            // A request of a function declares dictionaries too.
            Code::DictionaryMismatch => !self.calls,
            code => {
                BEFORE.contains(&code)
                    || (!self.migrates && BEFORE_WITHOUT_MIGRATION.contains(&code))
                    || (self.in_tx && BEFORE_IN_TRANSACTION.contains(&code))
            }
        }
    }

    /// After a transaction that was rolled back.
    pub(in crate::reply) fn aborted(&self, code: Option<Code>) -> Outcome {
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
    pub(in crate::reply) fn without_reply(&self) -> Outcome {
        if self.reach == Reach::Nothing {
            Outcome::NotApplied
        } else {
            Outcome::Unknown
        }
    }

    /// Whether the same request can succeed later, with nothing else done for it.
    pub(in crate::reply) fn is_retryable(&self, code: Option<Code>, outcome: Outcome) -> bool {
        let Some(code) = code.filter(|code| RETRYABLE.contains(code)) else {
            return false;
        };
        if outcome != Outcome::NotApplied && !self.repeatable {
            return false;
        }
        match self.reach {
            // The transaction is over, or the commit is refused again.
            Reach::Commit => false,
            Reach::Alone(op) if SPENT_REQUESTS.contains(&op) => false,
            // A write may have been staged before the refusal, also when a busy
            // validator gave it. Then the transaction can only be rolled back.
            Reach::Nothing if self.in_tx => code == Code::ServerBusy,
            _ => !self.in_tx,
        }
    }
}

/// Whether `test` holds for an operation of the body or of one under it.
fn any(body: &BodyPlan, test: &dyn Fn(&str, Deed) -> bool) -> bool {
    body.ops.iter().any(|op| match &op.kind {
        OpKind::Batch(body) | OpKind::Loop(body) => any(body, test),
        _ => test(op.op, op.deed),
    })
}

/// Whether something in the body commits on its own, in a transaction too.
fn administers(body: &BodyPlan) -> bool {
    any(body, &|_, deed| deed == Deed::Administers)
}

/// Whether nothing but its subscriptions is more than a read.
fn only_subscribes(body: &BodyPlan) -> bool {
    !any(body, &|op, deed| deed != Deed::Reads && op != "subscribe")
}

fn reach_of(body: &BodyPlan, in_tx: bool) -> Reach {
    if !any(body, &|_, deed| deed != Deed::Reads) {
        return Reach::Nothing;
    }
    if only_subscribes(body) {
        return Reach::Held;
    }
    if !administers(body) {
        if in_tx {
            return Reach::Held;
        }
        if body.transactional {
            return Reach::Whole;
        }
    }
    let [only] = body.ops.as_slice() else {
        return Reach::Steps;
    };
    match (&only.kind, only.deed) {
        (OpKind::Batch(body), _) => reach_of(body, in_tx),
        (OpKind::Loop(_), _) => Reach::Steps,
        // It may write more than once.
        _ if only.op == "call" => Reach::Steps,
        (_, Deed::Writes) => Reach::Whole,
        _ => Reach::Alone(only.op),
    }
}

/// The lists under their names in TypeScript, for the test that compares them.
#[cfg(test)]
pub(crate) fn lists() -> [(&'static str, Vec<&'static str>); 8] {
    let labels = |codes: &[Code]| codes.iter().map(|code| code.label()).collect();
    [
        (
            "REQUESTS",
            [READING_REQUESTS.as_slice(), &REPEATABLE_REQUESTS].concat(),
        ),
        ("OPS", [READS.as_slice(), &REPEATABLE].concat()),
        // The nested bodies and the read are told by their own rules here.
        (
            "DATA_OPS",
            [WRITES.as_slice(), &["from", "batch", "for_each"]].concat(),
        ),
        ("BEFORE_ANY_OP", labels(BEFORE)),
        (
            "BEFORE_ANY_OP_WITHOUT_MIGRATION",
            labels(BEFORE_WITHOUT_MIGRATION),
        ),
        ("AFTER_OPS", labels(AFTER)),
        ("UNKNOWN_OUTCOME_CODES", labels(IN_DOUBT)),
        ("RETRYABLE_ERROR_CODES", labels(RETRYABLE)),
    ]
}
