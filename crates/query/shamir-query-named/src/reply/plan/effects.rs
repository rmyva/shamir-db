//! What a request may leave on the server when it is refused: a port of
//! `repeatable.ts` and of `Refusal` (`client_action.rs`). Where the two differ,
//! and where neither is sure, the outcome is unknown.

use shamir_query_types::wire::WireFaultCode as Code;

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

/// Requests that do no more when they are sent twice.
const REPEATABLE_REQUESTS: [&str; 5] = [
    "cancel_cursor",
    "tx_rollback",
    "repl",
    "open_rest_session",
    "issue_rest_nonces",
];

const READS: [&str; 21] = [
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

const MIGRATION: &str = "application_schema";

/// Given when the server itself cannot tell what became of a write
/// (`UNKNOWN_OUTCOME_CODES` in `errors.ts`).
const IN_DOUBT: [Code; 6] = [
    Code::WalOutcomeUnknown,
    Code::WalDurability,
    Code::Internal,
    Code::Timeout,
    Code::SchemaMigrationInDoubt,
    Code::SchemaMigrationPostconditionFailed,
];

/// Also given after the operations ran.
const AFTER: [Code; 4] = [
    Code::ResultTooLarge,
    Code::Cancelled,
    Code::WalDurability,
    Code::SchemaMigrationInDoubt,
];

/// Given only before any operation of a batch runs.
const BEFORE: [Code; 5] = [
    Code::UnsupportedQueryVersion,
    Code::DictionaryMismatch,
    Code::ReadOnlyReplica,
    Code::OnlineBackupFollowerReadOnly,
    Code::VisibilityWaitInvalid,
];

/// The same, unless the batch holds a schema migration, which gives them itself.
const BEFORE_WITHOUT_MIGRATION: [Code; 3] = [
    Code::PermissionDenied,
    Code::HmacRequired,
    Code::HmacMismatch,
];

/// The same request may succeed later (`RETRYABLE_ERROR_CODES` in `errors.ts`).
const RETRYABLE: [Code; 13] = [
    Code::LockTimeout,
    Code::TxConflict,
    Code::ReadOnlyReplica,
    Code::WalRetentionExceeded,
    Code::ServerBusy,
    Code::OnlineExportScopeUnavailable,
    Code::IndexDrainInProgress,
    Code::SchemaMigrationInProgress,
    Code::SchemaMigrationFollowerReadOnly,
    Code::TxHandleConflict,
    Code::OnlineBackupFollowerReadOnly,
    Code::CursorIdConflict,
    Code::TableRenameInProgress,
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

/// What a request may leave behind.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Effects {
    changes: bool,
    repeatable: bool,
    /// Refused, it leaves nothing of itself.
    whole: bool,
    /// Its writes only wait for the commit, which is a request of its own.
    stages: bool,
    migrates: bool,
    administers: bool,
}

impl Effects {
    /// Of a request that is no batch.
    pub(crate) fn of_request(op: &str) -> Self {
        let reads = READING_REQUESTS.contains(&op);
        Self {
            changes: !reads,
            repeatable: reads || REPEATABLE_REQUESTS.contains(&op),
            whole: true,
            ..Self::default()
        }
    }

    /// Of a batch, `in_tx` when it runs in a transaction that is open.
    pub(crate) fn of_batch(body: &BodyPlan, in_tx: bool) -> Self {
        let administers = any(body, |_, deed| deed == Deed::Administers);
        Self {
            changes: any(body, |_, deed| deed != Deed::Reads),
            repeatable: !any(body, |_, deed| {
                matches!(deed, Deed::Writes | Deed::Administers)
            }),
            whole: if in_tx {
                is_one_operation(body, true)
            } else {
                is_all_or_nothing(body)
            },
            stages: in_tx && !administers,
            migrates: any(body, |op, _| op == MIGRATION),
            administers,
        }
    }

    /// After a refusal. Only the static check of the scopes names the operation
    /// it refused. `None` is a code this version does not know.
    pub(in crate::reply) fn refused(&self, code: Option<Code>, names_operation: bool) -> Outcome {
        if !self.changes {
            return Outcome::NotApplied;
        }
        let Some(code) = code else {
            return Outcome::Unknown;
        };
        let nothing_left = match code {
            // One write is behind it. What else the request did is not said.
            Code::WriteCommittedVisibilityPending if self.whole && !self.stages => {
                return Outcome::Applied;
            }
            Code::WriteCommittedVisibilityPending => false,
            code if IN_DOUBT.contains(&code) => false,
            _ if self.stages => true,
            code if AFTER.contains(&code) => false,
            _ if self.whole => true,
            Code::UnknownRepoScope => names_operation,
            // Also given in turn to an administrative write.
            Code::SchemaMigrationInProgress => !self.migrates && !self.administers,
            code => {
                BEFORE.contains(&code)
                    || (!self.migrates && BEFORE_WITHOUT_MIGRATION.contains(&code))
            }
        };
        if nothing_left {
            Outcome::NotApplied
        } else {
            Outcome::Unknown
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
        if self.changes {
            Outcome::Unknown
        } else {
            Outcome::NotApplied
        }
    }

    /// Whether the same request may be sent again after `outcome`. After a
    /// transaction that was rolled back it is the whole transaction.
    pub(in crate::reply) fn is_retryable(&self, code: Option<Code>, outcome: Outcome) -> bool {
        let is_transient = code.is_some_and(|code| RETRYABLE.contains(&code));
        is_transient && (outcome == Outcome::NotApplied || self.repeatable)
    }
}

/// Whether `test` holds for an operation of the body or of one under it.
fn any(body: &BodyPlan, test: fn(&str, Deed) -> bool) -> bool {
    body.ops.iter().any(|op| match &op.kind {
        OpKind::Batch(body) | OpKind::Loop(body) => any(body, test),
        _ => test(op.op, op.deed),
    })
}

fn is_all_or_nothing(body: &BodyPlan) -> bool {
    if body.transactional {
        !any(body, |_, deed| deed == Deed::Administers)
    } else {
        is_one_operation(body, false)
    }
}

/// Whether the body is one operation that applies as a whole. In a transaction
/// a nested `transactional` adds nothing.
fn is_one_operation(body: &BodyPlan, in_tx: bool) -> bool {
    let [only] = body.ops.as_slice() else {
        return false;
    };
    match &only.kind {
        OpKind::Batch(body) if in_tx => is_one_operation(body, true),
        OpKind::Batch(body) => is_all_or_nothing(body),
        OpKind::Loop(_) => false,
        _ => !["call", MIGRATION].contains(&only.op),
    }
}

/// The lists of this file under their names in TypeScript, for the test that
/// compares them.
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
        ("BEFORE_ANY_OP", labels(&BEFORE)),
        (
            "BEFORE_ANY_OP_WITHOUT_MIGRATION",
            labels(&BEFORE_WITHOUT_MIGRATION),
        ),
        ("AFTER_OPS", labels(&AFTER)),
        ("UNKNOWN_OUTCOME_CODES", labels(&IN_DOUBT)),
        ("RETRYABLE_ERROR_CODES", labels(&RETRYABLE)),
    ]
}
