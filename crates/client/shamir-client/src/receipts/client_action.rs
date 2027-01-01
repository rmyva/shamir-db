//! What a failed request means for the application: retry, recovery action,
//! unknown outcome. The fault table is the one of the TypeScript client
//! (`core/support/errors.ts`).

use shamir_query_types::admin::schema_migration::SchemaMigrationAdminOp;
use shamir_query_types::batch::{BatchOp, BatchRequest, TransactionStatus};
use shamir_query_types::wire::{DbRequest, WireFaultCode};

use crate::{ClientError, CloseCause};

/// The context of a login the server closed before it sent the challenge:
/// nothing derived from the password had left.
const REFUSED_BEFORE_CHALLENGE: &str = "login refused before the challenge";

/// What a request that got no usable reply can have left on the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LostOutcome {
    /// Nothing: it changes nothing, or it never left the client.
    NothingApplied,
    /// It may have been applied.
    Unknown,
}

impl LostOutcome {
    /// Of a sent request, by the rule of every SDK: only reads and idempotent
    /// closes leave nothing, everything unlisted is a write.
    pub fn of(request: &DbRequest) -> Self {
        match request {
            DbRequest::Execute { batch, .. } | DbRequest::TxExecute { batch, .. } => {
                Self::of_batch(batch)
            }
            DbRequest::Ping
            | DbRequest::WaitForVisibility { .. }
            | DbRequest::Status
            | DbRequest::GetRecord { .. }
            | DbRequest::ListAuthKeys { .. }
            | DbRequest::GetDdlOpStatus { .. }
            | DbRequest::CancelCursor { .. }
            | DbRequest::TxRollback { .. }
            | DbRequest::Repl(_)
            | DbRequest::OpenRestSession { .. }
            | DbRequest::IssueRestNonces { .. } => Self::NothingApplied,
            _ => Self::Unknown,
        }
    }

    /// [`Self::of`] a request that carries `batch`.
    pub fn of_batch(batch: &BatchRequest) -> Self {
        if repeatable_batch(batch) {
            Self::NothingApplied
        } else {
            Self::Unknown
        }
    }
}

fn repeatable_batch(batch: &BatchRequest) -> bool {
    batch.queries.values().all(|entry| repeatable_op(&entry.op))
}

fn repeatable_op(op: &BatchOp) -> bool {
    match op {
        BatchOp::Batch(sub) => repeatable_batch(&sub.batch),
        BatchOp::ForEach(for_each) => repeatable_batch(&for_each.batch),
        BatchOp::ApplicationSchema(admin) => !matches!(
            admin,
            SchemaMigrationAdminOp::ApplyApplicationSchemaMigration(_)
        ),
        other => matches!(
            other,
            BatchOp::Read(_)
                | BatchOp::List(_)
                | BatchOp::AccessTree(_)
                | BatchOp::DescribeFunction(_)
                | BatchOp::ExportFunction(_)
                | BatchOp::CheckFunction(_)
                | BatchOp::DescribeTable(_)
                | BatchOp::DescribeRepo(_)
                | BatchOp::GetTableSchema(_)
                | BatchOp::GetBufferConfig(_)
                | BatchOp::ListValidators(_)
                | BatchOp::ChangesSince(_)
                | BatchOp::ListActivity(_)
                | BatchOp::ReadLog(_)
                | BatchOp::ReadAudit(_)
                | BatchOp::ServerMetrics(_)
                | BatchOp::ListShapeStats(_)
                | BatchOp::BackupStatus(_)
                | BatchOp::ExportStatus(_)
                | BatchOp::ListPublications(_)
                | BatchOp::ListSubscriptions(_)
                | BatchOp::ReplicationStatus(_)
                | BatchOp::ListJournalHolds(_)
                | BatchOp::InternerDump(_)
                | BatchOp::InternerTouch(_)
                | BatchOp::CancelRequest(_)
                | BatchOp::CancelTx(_)
                | BatchOp::CancelCursorAdmin(_)
        ),
    }
}

/// Refusal codes the server gives only before any operation of a batch runs.
const BEFORE_ANY_OP: [WireFaultCode; 5] = [
    WireFaultCode::UnsupportedQueryVersion,
    WireFaultCode::DictionaryMismatch,
    WireFaultCode::ReadOnlyReplica,
    WireFaultCode::OnlineBackupFollowerReadOnly,
    WireFaultCode::VisibilityWaitInvalid,
];

/// The same, unless the batch holds a schema migration, which gives them itself.
/// `schema_migration_in_progress` is also given in turn to an administrative
/// write, so it needs a batch without one.
const BEFORE_ANY_OP_WITHOUT_MIGRATION: [WireFaultCode; 3] = [
    WireFaultCode::PermissionDenied,
    WireFaultCode::HmacRequired,
    WireFaultCode::HmacMismatch,
];

/// Refusal codes also given after the operations ran.
const AFTER_OPS: [WireFaultCode; 4] = [
    WireFaultCode::ResultTooLarge,
    WireFaultCode::Cancelled,
    WireFaultCode::WalDurability,
    WireFaultCode::SchemaMigrationInDoubt,
];

/// What a database error of a sent request can leave on the server.
///
/// A batch that is not transactional commits each operation on its own, yet one
/// error answers it all.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Refusal {
    writes: bool,
    all_or_nothing: bool,
    migrates: bool,
    administers: bool,
}

impl Refusal {
    pub(crate) fn of(request: &DbRequest) -> Self {
        // The data operations of a transaction only stage, its commit is a
        // request of its own; administrative writes commit at once.
        let (batch, in_tx) = match request {
            DbRequest::Execute { batch, .. } => (batch, false),
            DbRequest::TxExecute { batch, .. } if writes_outside_transaction(batch) => {
                (batch, true)
            }
            DbRequest::TxExecute { .. } => return Self::default(),
            _ => {
                let writes = LostOutcome::of(request) == LostOutcome::Unknown;
                return Self {
                    writes,
                    all_or_nothing: writes,
                    ..Self::default()
                };
            }
        };
        Self {
            writes: !repeatable_batch(batch),
            all_or_nothing: if in_tx {
                single_operation(batch, true)
            } else {
                all_or_nothing(batch)
            },
            migrates: holds_migration(batch),
            administers: writes_outside_transaction(batch),
        }
    }

    fn may_have_written(self, code: Option<WireFaultCode>, names_an_operation: bool) -> bool {
        if !self.writes {
            return false;
        }
        let Some(code) = code else {
            return !self.all_or_nothing;
        };
        if AFTER_OPS.contains(&code) {
            return true;
        }
        // Only the static scope check names the operation it refused.
        !(self.all_or_nothing
            || BEFORE_ANY_OP.contains(&code)
            || (code == WireFaultCode::UnknownRepoScope && names_an_operation)
            || (!self.migrates && BEFORE_ANY_OP_WITHOUT_MIGRATION.contains(&code))
            || (code == WireFaultCode::SchemaMigrationInProgress
                && !self.migrates
                && !self.administers))
    }

    /// `error`, marked unknown where a write may be behind it.
    pub(crate) fn apply(self, mut error: ClientError) -> ClientError {
        match &mut error {
            ClientError::Db {
                code,
                fault,
                outcome,
                ..
            } => {
                let named = fault.as_ref().is_some_and(|f| f.op_trace.is_some());
                let unknown_numeric =
                    shamir_query_types::wire::preflight::unknown_fault_number(code).is_some();
                if unknown_numeric {
                    *outcome = if self.writes {
                        LostOutcome::Unknown
                    } else {
                        LostOutcome::NothingApplied
                    };
                } else if self.may_have_written(WireFaultCode::from_label(code), named) {
                    *outcome = LostOutcome::Unknown;
                }
            }
            ClientError::AsOfVisibilityTimeout { outcome, .. } => {
                let code = Some(WireFaultCode::AsOfVisibilityTimeout);
                if self.may_have_written(code, false) {
                    *outcome = LostOutcome::Unknown;
                }
            }
            _ => {}
        }
        error
    }
}

/// Whether a refused batch leaves nothing of itself behind.
fn all_or_nothing(batch: &BatchRequest) -> bool {
    if batch.transactional {
        return !writes_outside_transaction(batch);
    }
    single_operation(batch, false)
}

/// Whether `batch` is one operation that applies as a whole. Inside a
/// transaction a sub-batch's own `transactional` flag adds nothing.
fn single_operation(batch: &BatchRequest, in_tx: bool) -> bool {
    let mut ops = batch.queries.values();
    match (ops.next(), ops.next()) {
        (Some(entry), None) => match &entry.op {
            BatchOp::Batch(sub) if in_tx => single_operation(&sub.batch, true),
            BatchOp::Batch(sub) => all_or_nothing(&sub.batch),
            BatchOp::ForEach(_) | BatchOp::Call(_) | BatchOp::ApplicationSchema(_) => false,
            _ => true,
        },
        _ => false,
    }
}

/// Administrative writes commit on their own, transaction or not.
fn writes_outside_transaction(batch: &BatchRequest) -> bool {
    batch.queries.values().any(|entry| match &entry.op {
        BatchOp::Batch(sub) => writes_outside_transaction(&sub.batch),
        BatchOp::ForEach(for_each) => writes_outside_transaction(&for_each.batch),
        op => op.is_admin() && !repeatable_op(op),
    })
}

fn holds_migration(batch: &BatchRequest) -> bool {
    batch.queries.values().any(|entry| match &entry.op {
        BatchOp::Batch(sub) => holds_migration(&sub.batch),
        BatchOp::ForEach(for_each) => holds_migration(&for_each.batch),
        op => matches!(op, BatchOp::ApplicationSchema(_)),
    })
}

/// Recovery the application performs after a fault; [`Self::as_str`] is the
/// name the TypeScript client uses.
#[non_exhaustive]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClientAction {
    CorrectOrRefreshSelection,
    RefreshSchemaOrCorrectTable,
    DiscardHandle,
    RefreshHandle,
    InspectOrIdempotent,
    RemoveDependenciesOrCascade,
    CheckAvailability,
    InspectOrWaitJob,
    RefreshOrBackoff,
    RefreshState,
    ResolveBinding,
    QuarantineRecovery,
    FinishPendingCreation,
    WaitForTransition,
    ReconnectAndReconcile,
    ReduceResultSize,
    ReconcileMigration,
    CorrectMigrationSet,
    ConnectToPrimary,
    RetryWithBackoff,
    CheckPrivileges,
    SignRequest,
    SimplifyRequest,
    CorrectRecord,
    CreateIndex,
    RollbackAndRestart,
}

impl ClientAction {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::CorrectOrRefreshSelection => "correct_or_refresh_selection",
            Self::RefreshSchemaOrCorrectTable => "refresh_schema_or_correct_table",
            Self::DiscardHandle => "discard_handle",
            Self::RefreshHandle => "refresh_handle",
            Self::InspectOrIdempotent => "inspect_or_idempotent",
            Self::RemoveDependenciesOrCascade => "remove_dependencies_or_cascade",
            Self::CheckAvailability => "check_availability",
            Self::InspectOrWaitJob => "inspect_or_wait_job",
            Self::RefreshOrBackoff => "refresh_or_backoff",
            Self::RefreshState => "refresh_state",
            Self::ResolveBinding => "resolve_binding",
            Self::QuarantineRecovery => "quarantine_recovery",
            Self::FinishPendingCreation => "finish_pending_creation",
            Self::WaitForTransition => "wait_for_transition",
            Self::ReconnectAndReconcile => "reconnect_and_reconcile",
            Self::ReduceResultSize => "reduce_result_size",
            Self::ReconcileMigration => "reconcile_migration",
            Self::CorrectMigrationSet => "correct_migration_set",
            Self::ConnectToPrimary => "connect_to_primary",
            Self::RetryWithBackoff => "retry_with_backoff",
            Self::CheckPrivileges => "check_privileges",
            Self::SignRequest => "sign_request",
            Self::SimplifyRequest => "simplify_request",
            Self::CorrectRecord => "correct_record",
            Self::CreateIndex => "create_index",
            Self::RollbackAndRestart => "rollback_and_restart",
        }
    }
}

/// `(retryable, action)` of a code this client recognizes. Unknown numeric codes
/// receive a request-derived outcome instead of a global outcome override.
const fn fault_policy(code: WireFaultCode) -> (bool, Option<ClientAction>) {
    match code {
        WireFaultCode::InvalidRequest
        | WireFaultCode::UnknownFieldId
        | WireFaultCode::DictionaryMismatch
        | WireFaultCode::AccessDenied
        | WireFaultCode::InternerQuotaExceeded
        | WireFaultCode::BadSlot
        | WireFaultCode::Validation
        | WireFaultCode::UniqueViolation
        | WireFaultCode::FkViolation
        | WireFaultCode::UnsupportedOperation
        | WireFaultCode::Internal
        | WireFaultCode::ConflictingBinding
        | WireFaultCode::MissingBinding
        | WireFaultCode::AmbiguousOutput
        | WireFaultCode::WalDurability
        | WireFaultCode::VersionConflict
        | WireFaultCode::WalRequiresReopen
        | WireFaultCode::WalOutcomeUnknown
        | WireFaultCode::CommitAdmissionRefused
        | WireFaultCode::Cancelled
        | WireFaultCode::CallInTxNotSupported
        | WireFaultCode::UnboundParam
        | WireFaultCode::TxExpired
        | WireFaultCode::SkipAborted
        | WireFaultCode::AsOfFutureVersion
        | WireFaultCode::AsOfReopenRequired
        | WireFaultCode::VisibilityFutureVersion
        | WireFaultCode::VisibilityWaitInvalid
        | WireFaultCode::WriteCommittedVisibilityPending
        | WireFaultCode::ResyncRequired
        | WireFaultCode::AsOfVisibilityTimeout
        | WireFaultCode::CursorExpired
        | WireFaultCode::CursorLimitExceeded
        | WireFaultCode::CursorPageTooLarge
        | WireFaultCode::CursorTemporalNotSupported => (false, None),
        WireFaultCode::TxConflict | WireFaultCode::WalRetentionExceeded => (true, None),
        WireFaultCode::UnknownDb | WireFaultCode::UnknownRepo => {
            (false, Some(ClientAction::CorrectOrRefreshSelection))
        }
        WireFaultCode::UnknownTable => (false, Some(ClientAction::RefreshSchemaOrCorrectTable)),
        WireFaultCode::CursorNotFound | WireFaultCode::OnlineExportNotFound => {
            (false, Some(ClientAction::DiscardHandle))
        }
        WireFaultCode::NotFound => (false, Some(ClientAction::RefreshHandle)),
        WireFaultCode::AlreadyExists => (false, Some(ClientAction::InspectOrIdempotent)),
        WireFaultCode::StillReferenced => (false, Some(ClientAction::RemoveDependenciesOrCascade)),
        WireFaultCode::OnlineExportUnavailable | WireFaultCode::BackupUnavailable => {
            (false, Some(ClientAction::CheckAvailability))
        }
        WireFaultCode::OnlineExportAlreadyRunning | WireFaultCode::BackupAlreadyRunning => {
            (false, Some(ClientAction::InspectOrWaitJob))
        }
        WireFaultCode::OnlineExportScopeUnavailable => (true, Some(ClientAction::RefreshOrBackoff)),
        // The table is frozen while a rename rebuilds it; the retry succeeds
        // once the rename completes.
        WireFaultCode::TableRenameInProgress => (true, Some(ClientAction::WaitForTransition)),
        WireFaultCode::ReplicationDestinationBound => (false, Some(ClientAction::ResolveBinding)),
        WireFaultCode::ReplicationDestinationQuarantined => {
            (false, Some(ClientAction::QuarantineRecovery))
        }
        WireFaultCode::PendingCreationBarrier => (false, Some(ClientAction::FinishPendingCreation)),
        WireFaultCode::IndexDrainInProgress => (true, Some(ClientAction::WaitForTransition)),
        WireFaultCode::ServerShuttingDown => (false, Some(ClientAction::ReconnectAndReconcile)),
        WireFaultCode::ResultTooLarge => (false, Some(ClientAction::ReduceResultSize)),
        WireFaultCode::SchemaMigrationInProgress => (true, Some(ClientAction::WaitForTransition)),
        WireFaultCode::SchemaMigrationInDoubt
        | WireFaultCode::SchemaMigrationPostconditionFailed => {
            (false, Some(ClientAction::ReconcileMigration))
        }
        WireFaultCode::SchemaMigrationChecksumMismatch
        | WireFaultCode::SchemaMigrationGap
        | WireFaultCode::SchemaMigrationOperationDeferred => {
            (false, Some(ClientAction::CorrectMigrationSet))
        }
        WireFaultCode::SchemaMigrationPredecessorMismatch => {
            (false, Some(ClientAction::RefreshState))
        }
        WireFaultCode::SchemaMigrationFollowerReadOnly
        | WireFaultCode::ReadOnlyReplica
        | WireFaultCode::OnlineBackupFollowerReadOnly => {
            (true, Some(ClientAction::ConnectToPrimary))
        }
        WireFaultCode::SchemaMigrationDurabilityUnavailable | WireFaultCode::BackupIoError => {
            (false, Some(ClientAction::CheckAvailability))
        }
        WireFaultCode::SchemaMigrationIdentityMismatch
        | WireFaultCode::InvalidOwner
        | WireFaultCode::BackupInvalidDestination => {
            (false, Some(ClientAction::CorrectOrRefreshSelection))
        }
        WireFaultCode::ServerBusy
        | WireFaultCode::TxHandleConflict
        | WireFaultCode::LockTimeout => (true, Some(ClientAction::RetryWithBackoff)),
        WireFaultCode::UserExists | WireFaultCode::Timeout => {
            (false, Some(ClientAction::InspectOrIdempotent))
        }
        WireFaultCode::TxNotFound | WireFaultCode::TxTooLarge => {
            (false, Some(ClientAction::DiscardHandle))
        }
        WireFaultCode::PermissionDenied => (false, Some(ClientAction::CheckPrivileges)),
        WireFaultCode::HmacRequired | WireFaultCode::HmacMismatch => {
            (false, Some(ClientAction::SignRequest))
        }
        WireFaultCode::NestingTooDeep => (false, Some(ClientAction::SimplifyRequest)),
        WireFaultCode::MissingRequired
        | WireFaultCode::TypeMismatch
        | WireFaultCode::OutOfRange
        | WireFaultCode::NotInEnum
        | WireFaultCode::WrongLength
        | WireFaultCode::TooShort
        | WireFaultCode::TooLong
        | WireFaultCode::NullNotAllowed
        | WireFaultCode::BadFormat
        | WireFaultCode::CompareViolation => (false, Some(ClientAction::CorrectRecord)),
        WireFaultCode::FkRequiresIndex | WireFaultCode::UniqueRequiresIndex => {
            (false, Some(ClientAction::CreateIndex))
        }
        WireFaultCode::RenameIndexFailed
        | WireFaultCode::RepositoryReplaced
        | WireFaultCode::TransactionAborted => (false, Some(ClientAction::RefreshState)),
        WireFaultCode::CrossFamilyCollision
        | WireFaultCode::InvalidUsername
        | WireFaultCode::TxWrongDb
        | WireFaultCode::UnknownRepoScope
        | WireFaultCode::BufferConfigNoEffect
        | WireFaultCode::AsOfBelowHistoryFloor => {
            (false, Some(ClientAction::CorrectOrRefreshSelection))
        }
        WireFaultCode::GatewayOpDisallowed => (false, Some(ClientAction::SimplifyRequest)),
        WireFaultCode::TxAlreadyOpen | WireFaultCode::TxWrongRepo => {
            (false, Some(ClientAction::DiscardHandle))
        }
        WireFaultCode::TxRollbackOnly => (false, Some(ClientAction::RollbackAndRestart)),
        WireFaultCode::CursorIdConflict => (true, Some(ClientAction::RetryWithBackoff)),
        WireFaultCode::UnsupportedQueryVersion => (false, Some(ClientAction::CheckAvailability)),
        _ => (false, None),
    }
}

/// Whether a request refused with `code` may succeed if tried again.
pub fn fault_is_retryable(code: WireFaultCode) -> bool {
    fault_policy(code).0
}

/// Whether a string code names a transient failure.
fn label_is_retryable(label: &str) -> bool {
    WireFaultCode::from_label(label).is_some_and(fault_is_retryable)
}

impl ClientError {
    /// `self` as the failure of the sent `request`: a lost reply of a
    /// repeatable request leaves nothing unknown, and a refusal of a batch that
    /// applies operation by operation can leave writes behind.
    pub(crate) fn of_request(mut self, request: &DbRequest) -> Self {
        if LostOutcome::of(request) == LostOutcome::NothingApplied {
            match &mut self {
                Self::ConnectionClosed(_, outcome)
                | Self::RequestTimeout(_, outcome)
                | Self::Server { outcome, .. } => *outcome = LostOutcome::NothingApplied,
                _ => {}
            }
        }
        Refusal::of(request).apply(self)
    }

    /// Whether the same request (after an aborted commit: the whole
    /// transaction) may succeed if tried again. Never `true` when the outcome
    /// of a write is unknown. The SDK itself retries nothing.
    pub fn is_retryable(&self) -> bool {
        match self {
            Self::ConnectTimeout(_) | Self::HandshakeTimeout(..) | Self::RestNotSent { .. } => true,
            // The server throttles logins by closing before the challenge.
            Self::Handshake {
                context,
                source: Some(source),
            } => {
                context.starts_with(REFUSED_BEFORE_CHALLENGE)
                    && matches!(
                        source.downcast_ref::<shamir_connect::Error>(),
                        Some(shamir_connect::Error::LoginRefused)
                    )
            }
            Self::RequestTimeout(_, outcome) => *outcome == LostOutcome::NothingApplied,
            Self::RestStatus { status, outcome } => {
                *outcome == LostOutcome::NothingApplied && matches!(status, 408 | 429 | 503)
            }
            Self::Server { code, .. } => code == "rate_limited" || label_is_retryable(code),
            Self::Db { code, .. } => label_is_retryable(code) && !self.is_outcome_unknown(),
            Self::TransactionOutcome(info) => {
                info.status == TransactionStatus::Aborted
                    && info
                        .abort_reason()
                        .is_some_and(|reason| fault_policy(reason.code()).0)
            }
            _ => false,
        }
    }

    /// What the application should do, for the faults that name an action.
    /// No repeating action is named where writes may be behind the refusal.
    pub fn client_action(&self) -> Option<ClientAction> {
        let code = match self {
            Self::Db { code, .. } | Self::Server { code, .. } => WireFaultCode::from_label(code),
            Self::AsOfBelowHistoryFloor { .. } => Some(WireFaultCode::AsOfBelowHistoryFloor),
            _ => self.abort_reason_code(),
        };
        let action = code.and_then(|code| fault_policy(code).1);
        action.filter(|action| {
            !(matches!(
                action,
                ClientAction::RetryWithBackoff | ClientAction::RefreshOrBackoff
            ) && matches!(
                self,
                Self::Db {
                    outcome: LostOutcome::Unknown,
                    ..
                }
            ))
        })
    }

    /// Whether a write sent with the failed request may have been applied.
    /// Such a write must not be repeated before it is reconciled. `false` only
    /// where it is known: nothing to apply, not sent, refused, aborted, or
    /// committed.
    pub fn is_outcome_unknown(&self) -> bool {
        match self {
            Self::TransactionOutcome(info) => info.status == TransactionStatus::Indeterminate,
            Self::Db { code, outcome, .. } => {
                *outcome == LostOutcome::Unknown
                    || matches!(
                        WireFaultCode::from_label(code),
                        Some(
                            WireFaultCode::WalOutcomeUnknown
                                | WireFaultCode::WalDurability
                                | WireFaultCode::Internal
                                | WireFaultCode::Timeout
                                | WireFaultCode::SchemaMigrationInDoubt
                                | WireFaultCode::SchemaMigrationPostconditionFailed
                        )
                    )
            }
            // Only these envelope codes are sent before the dispatch; a code this
            // client does not know may follow it.
            Self::Server { code, outcome } => {
                *outcome == LostOutcome::Unknown
                    && !matches!(
                        code.as_str(),
                        "session_expired" | "session_invalidated" | "rate_limited"
                    )
            }
            Self::Tls { .. }
            | Self::Handshake { .. }
            | Self::HandshakeTimeout(..)
            | Self::ConnectTimeout(_)
            | Self::InvalidUsername(_)
            | Self::InvalidCredential(_)
            | Self::CredentialSigner(_)
            | Self::PrimaryLoginRequired
            | Self::ServerIdentityChanged(_)
            | Self::UnknownServer { .. }
            | Self::InvalidPassword(_)
            | Self::ConnectionClosed(CloseCause::PasswordChanged, _)
            | Self::RestNotSent { .. }
            | Self::Encode(_)
            | Self::IdEncodingWithRefs { .. }
            | Self::AsOfFutureVersion { .. }
            | Self::AsOfBelowHistoryFloor { .. }
            | Self::AsOfReopenRequired { .. }
            | Self::ResyncRequired { .. }
            | Self::VisibilityFutureVersion { .. }
            | Self::VisibilityWaitInvalid { .. }
            | Self::WriteCommittedVisibilityPending { .. } => false,
            Self::ConnectionClosed(_, outcome)
            | Self::RequestTimeout(_, outcome)
            | Self::AsOfVisibilityTimeout { outcome, .. }
            | Self::RestStatus { outcome, .. }
            | Self::RestOutcomeUnknown { outcome, .. } => *outcome == LostOutcome::Unknown,
            // Lost transport or unreadable reply; a new variant lands here.
            _ => true,
        }
    }
}
