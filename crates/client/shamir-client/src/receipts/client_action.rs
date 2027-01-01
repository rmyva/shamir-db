//! What a failed request means for the application: retry, recovery action,
//! unknown outcome. The fault table is the one of the TypeScript client
//! (`core/support/errors.ts`); what a refusal leaves is told by the rule all
//! clients share (`shamir_query_types::batch::refusal`).

use shamir_query_types::batch::refusal::codes::IN_DOUBT;
use shamir_query_types::batch::refusal::{Body, Effects, Outcome};
use shamir_query_types::batch::{BatchRequest, TransactionStatus};
use shamir_query_types::wire::{DbRequest, WireFault, WireFaultCode};

use crate::error::{detailed_fault, render_fault};
use crate::{ClientError, CloseCause};

/// The context of a login the server closed before it sent the challenge:
/// nothing derived from the password had left.
const REFUSED_BEFORE_CHALLENGE: &str = "login refused before the challenge";

/// What a request that failed can have left on the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LostOutcome {
    /// Nothing: it changes nothing, it never left the client, or its refusal
    /// proves it.
    NothingApplied,
    /// It may have been applied.
    Unknown,
}

impl LostOutcome {
    /// Of a sent request without a reply, by the rule of every SDK: only reads
    /// and idempotent closes leave nothing, everything unlisted is a write.
    pub fn of(request: &DbRequest) -> Self {
        Self::without_reply(&Effects::of(request))
    }

    /// [`Self::of`] a request that carries `batch`.
    pub fn of_batch(batch: &BatchRequest) -> Self {
        Self::without_reply(&Effects::of_batch(&Body::of(batch), false))
    }

    fn without_reply(effects: &Effects) -> Self {
        if effects.is_repeatable() {
            Self::NothingApplied
        } else {
            Self::Unknown
        }
    }

    /// Of a refusal by its code alone, before the request is known: whether it
    /// leaves in doubt even a write that is one transaction.
    pub(crate) fn of_code(code: Option<WireFaultCode>) -> Self {
        if code.is_none_or(|code| IN_DOUBT.contains(&code)) {
            Self::Unknown
        } else {
            Self::NothingApplied
        }
    }
}

/// What a database error of a sent request can leave on the server.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Refusal(Effects);

impl Refusal {
    pub(crate) fn of(request: &DbRequest) -> Self {
        Self(Effects::of(request))
    }

    /// Of a request that carries `batch`.
    pub(crate) fn of_batch(batch: &BatchRequest) -> Self {
        Self(Effects::of_batch(&Body::of(batch), false))
    }

    /// What only opens or repeats something leaves no write behind.
    fn outcome(
        self,
        code: Option<WireFaultCode>,
        names_operation: bool,
        outer_scope_fence: bool,
    ) -> LostOutcome {
        if self.0.changes()
            && self
                .0
                .refused_with_scope_marker(code, names_operation, outer_scope_fence)
                == Outcome::Unknown
        {
            LostOutcome::Unknown
        } else {
            LostOutcome::NothingApplied
        }
    }

    /// `error` with what the request it refused can have left.
    pub(crate) fn apply(self, mut error: ClientError) -> ClientError {
        match &mut error {
            ClientError::Db {
                code,
                fault,
                outcome,
                ..
            } => {
                let named = fault.as_ref().is_some_and(|f| f.op_trace.is_some());
                let outer_scope_fence = fault.as_ref().is_some_and(|f| {
                    f.code == WireFaultCode::DictionaryMismatch && f.repo.is_some()
                });
                *outcome = self.outcome(WireFaultCode::from_label(code), named, outer_scope_fence);
            }
            ClientError::AsOfVisibilityTimeout { outcome, .. } => {
                *outcome = self.outcome(Some(WireFaultCode::AsOfVisibilityTimeout), false, false);
            }
            _ => {}
        }
        match &error {
            ClientError::Db { code, .. }
                if self.0.spends_challenge()
                    && !error.is_outcome_unknown()
                    && label_is_retryable(code) =>
            {
                ClientError::ProofSpent(Box::new(error))
            }
            _ => error,
        }
    }

    /// `error` of its transaction. A rollback undoes no administrative operation
    /// of the batch: then it is a refusal with an unknown outcome.
    pub(crate) fn apply_to_abort(self, error: ClientError) -> ClientError {
        let info = match error {
            ClientError::TransactionOutcome(info) if info.status == TransactionStatus::Aborted => {
                info
            }
            other => return other,
        };
        let code = info.abort_reason().map(|reason| reason.code());
        if self.0.aborted(code) != Outcome::Unknown {
            return ClientError::TransactionOutcome(info);
        }
        let fault = info
            .reason
            .unwrap_or_else(|| WireFault::code(WireFaultCode::TransactionAborted));
        let (code, message) = render_fault(&fault);
        ClientError::Db {
            code,
            message: format!(
                "{message}; the transaction was rolled back, but not the administrative \
                 operations beside it"
            ),
            fault: detailed_fault(Box::new(fault)),
            outcome: LostOutcome::Unknown,
        }
    }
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

/// `(retryable, action)` of a wire code. No wildcard arm: a new code does not
/// compile until it is classified here.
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
        // The enum is open to other crates; a test asks for every code it has.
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
    /// repeatable request leaves nothing unknown, and a refusal is judged by the
    /// request it answers.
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
        if let Self::ProofSpent(refusal) = self {
            return refusal.client_action().filter(|action| {
                !matches!(
                    action,
                    ClientAction::RetryWithBackoff | ClientAction::RefreshOrBackoff
                )
            });
        }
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
            | Self::NotSent(_)
            | Self::NamedSubscriptionUnavailable { .. }
            | Self::RefreshFailed(_)
            | Self::ProofSpent(_)
            | Self::Encode(_)
            | Self::IdEncodingWithRefs { .. }
            | Self::AsOfFutureVersion { .. }
            | Self::AsOfBelowHistoryFloor { .. }
            | Self::AsOfReopenRequired { .. }
            | Self::ResyncRequired { .. }
            | Self::VisibilityFutureVersion { .. }
            | Self::VisibilityWaitInvalid { .. }
            | Self::WriteCommittedVisibilityPending { .. } => false,
            Self::BeforeSending(_) => false,
            Self::ConnectionClosed(_, outcome)
            | Self::RequestTimeout(_, outcome)
            | Self::Db { outcome, .. }
            | Self::AsOfVisibilityTimeout { outcome, .. }
            | Self::RestStatus { outcome, .. }
            | Self::RestOutcomeUnknown { outcome, .. } => *outcome == LostOutcome::Unknown,
            // Lost transport or unreadable reply; a new variant lands here.
            _ => true,
        }
    }
}
