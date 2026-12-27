//! [`TransactionInfo`] — MVCC transaction metadata in batch responses.

use crate::batch::VisibilityState;
use crate::wire::{WireFault, WireFaultCode};
use serde::{Deserialize, Deserializer, Serialize};

/// Numeric transaction outcome on row 15.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransactionStatus {
    Committed,
    Aborted,
    Indeterminate,
}

impl Serialize for TransactionStatus {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u64(match self {
            Self::Committed => 0,
            Self::Aborted => 1,
            Self::Indeterminate => 2,
        })
    }
}

impl<'de> Deserialize<'de> for TransactionStatus {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct StatusVisitor;
        impl<'de> serde::de::Visitor<'de> for StatusVisitor {
            type Value = TransactionStatus;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("transaction status 0, 1, or 2")
            }
            fn visit_u64<E: serde::de::Error>(self, value: u64) -> Result<Self::Value, E> {
                match value {
                    0 => Ok(TransactionStatus::Committed),
                    1 => Ok(TransactionStatus::Aborted),
                    2 => Ok(TransactionStatus::Indeterminate),
                    _ => Err(E::custom("unknown transaction status")),
                }
            }
        }
        deserializer.deserialize_any(StatusVisitor)
    }
}

/// Closed numeric classification of why a batch transaction aborted.
///
/// The discriminants are the stable numeric [`WireFaultCode`] ids carried
/// on the wire (`TransactionInfo::abort_code` / `reason` member 0). They
/// are appended in the fault-code namespace and never reused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u64)]
pub enum TransactionAbortReason {
    InvalidRequest = 0,
    UnknownFieldId = 1,
    DictionaryMismatch = 2,
    AccessDenied = 3,
    InternerQuotaExceeded = 4,
    BadSlot = 5,
    Validation = 6,
    UniqueViolation = 7,
    FkViolation = 8,
    UnsupportedOperation = 9,
    Internal = 10,
    ConflictingBinding = 11,
    MissingBinding = 12,
    AmbiguousOutput = 13,
    WalDurability = 14,
    TxConflict = 15,
    VersionConflict = 16,
    WalRequiresReopen = 17,
    WalOutcomeUnknown = 18,
    WalRetentionExceeded = 19,
    CommitAdmissionRefused = 20,
    Cancelled = 21,
    MigrationFrozen = 22,
    CallInTxNotSupported = 23,
    UnboundParam = 24,
    TxExpired = 25,
    SkipAborted = 26,
    AsOfFutureVersion = 27,
    AsOfReopenRequired = 28,
    VisibilityFutureVersion = 29,
    VisibilityWaitInvalid = 30,
    WriteCommittedVisibilityPending = 31,
    ResyncRequired = 32,
    AsOfVisibilityTimeout = 33,
    CursorExpired = 34,
    CursorLimitExceeded = 35,
    CursorPageTooLarge = 36,
    CursorTemporalNotSupported = 37,
    UnknownDb = 38,
    UnknownRepo = 39,
    UnknownTable = 40,
    CursorNotFound = 41,
    NotFound = 42,
    AlreadyExists = 43,
    StillReferenced = 44,
    OnlineExportNotFound = 45,
    OnlineExportUnavailable = 46,
    OnlineExportAlreadyRunning = 47,
    OnlineExportScopeUnavailable = 48,
    BackupAlreadyRunning = 49,
    BackupUnavailable = 50,
    MigrationRestartRequired = 51,
    MigrationStateChanged = 52,
    MigrationResidualLag = 53,
    ReplicationDestinationBound = 54,
    ReplicationDestinationQuarantined = 55,
    PendingCreationBarrier = 56,
    IndexDrainInProgress = 57,
    ServerShuttingDown = 58,
    ResultTooLarge = 59,
    SchemaMigrationInProgress = 60,
    SchemaMigrationInDoubt = 61,
    SchemaMigrationChecksumMismatch = 62,
    SchemaMigrationGap = 63,
    SchemaMigrationPredecessorMismatch = 64,
    SchemaMigrationFollowerReadOnly = 65,
    SchemaMigrationDurabilityUnavailable = 66,
    SchemaMigrationPostconditionFailed = 67,
    SchemaMigrationIdentityMismatch = 68,
    SchemaMigrationOperationDeferred = 69,
    ServerBusy = 70,
    UserExists = 71,
    TxNotFound = 72,
    TxTooLarge = 73,
    TxHandleConflict = 74,
    Timeout = 75,
    LockTimeout = 76,
    ReadOnlyReplica = 77,
    OnlineBackupFollowerReadOnly = 78,
    PermissionDenied = 79,
    HmacRequired = 80,
    HmacMismatch = 81,
    InvalidOwner = 82,
    BackupInvalidDestination = 83,
    BackupIoError = 84,
    NestingTooDeep = 85,
    MissingRequired = 86,
    TypeMismatch = 87,
    OutOfRange = 88,
    NotInEnum = 89,
    WrongLength = 90,
    TooShort = 91,
    TooLong = 92,
    NullNotAllowed = 93,
    BadFormat = 94,
    CompareViolation = 95,
    FkRequiresIndex = 96,
    UniqueRequiresIndex = 97,
    RenameIndexFailed = 98,
    CrossFamilyCollision = 99,
    RepositoryReplaced = 100,
    GatewayOpDisallowed = 101,
    InvalidUsername = 102,
    TxAlreadyOpen = 103,
    TxWrongDb = 104,
    TxWrongRepo = 105,
    UnknownRepoScope = 106,
    BufferConfigNoEffect = 107,
    CursorIdConflict = 108,
    UnsupportedQueryVersion = 109,
    TransactionAborted = 110,
    TxRollbackOnly = 111,
    AsOfBelowHistoryFloor = 112,
}

impl TransactionAbortReason {
    /// The stable numeric id carried in `TransactionInfo::abort_code`.
    pub const fn as_u64(&self) -> u64 {
        *self as u64
    }

    /// The closed classification for a numeric id; `None` for unregistered ids.
    pub fn from_number(n: u64) -> Option<Self> {
        WireFaultCode::from_number(n).map(Self::from_code)
    }

    /// The numeric fault code that classifies this abort reason.
    pub const fn code(self) -> WireFaultCode {
        match self {
            Self::InvalidRequest => WireFaultCode::InvalidRequest,
            Self::UnknownFieldId => WireFaultCode::UnknownFieldId,
            Self::DictionaryMismatch => WireFaultCode::DictionaryMismatch,
            Self::AccessDenied => WireFaultCode::AccessDenied,
            Self::InternerQuotaExceeded => WireFaultCode::InternerQuotaExceeded,
            Self::BadSlot => WireFaultCode::BadSlot,
            Self::Validation => WireFaultCode::Validation,
            Self::UniqueViolation => WireFaultCode::UniqueViolation,
            Self::FkViolation => WireFaultCode::FkViolation,
            Self::UnsupportedOperation => WireFaultCode::UnsupportedOperation,
            Self::Internal => WireFaultCode::Internal,
            Self::ConflictingBinding => WireFaultCode::ConflictingBinding,
            Self::MissingBinding => WireFaultCode::MissingBinding,
            Self::AmbiguousOutput => WireFaultCode::AmbiguousOutput,
            Self::WalDurability => WireFaultCode::WalDurability,
            Self::TxConflict => WireFaultCode::TxConflict,
            Self::VersionConflict => WireFaultCode::VersionConflict,
            Self::WalRequiresReopen => WireFaultCode::WalRequiresReopen,
            Self::WalOutcomeUnknown => WireFaultCode::WalOutcomeUnknown,
            Self::WalRetentionExceeded => WireFaultCode::WalRetentionExceeded,
            Self::CommitAdmissionRefused => WireFaultCode::CommitAdmissionRefused,
            Self::Cancelled => WireFaultCode::Cancelled,
            Self::MigrationFrozen => WireFaultCode::MigrationFrozen,
            Self::CallInTxNotSupported => WireFaultCode::CallInTxNotSupported,
            Self::UnboundParam => WireFaultCode::UnboundParam,
            Self::TxExpired => WireFaultCode::TxExpired,
            Self::SkipAborted => WireFaultCode::SkipAborted,
            Self::AsOfFutureVersion => WireFaultCode::AsOfFutureVersion,
            Self::AsOfReopenRequired => WireFaultCode::AsOfReopenRequired,
            Self::VisibilityFutureVersion => WireFaultCode::VisibilityFutureVersion,
            Self::VisibilityWaitInvalid => WireFaultCode::VisibilityWaitInvalid,
            Self::WriteCommittedVisibilityPending => WireFaultCode::WriteCommittedVisibilityPending,
            Self::ResyncRequired => WireFaultCode::ResyncRequired,
            Self::AsOfVisibilityTimeout => WireFaultCode::AsOfVisibilityTimeout,
            Self::CursorExpired => WireFaultCode::CursorExpired,
            Self::CursorLimitExceeded => WireFaultCode::CursorLimitExceeded,
            Self::CursorPageTooLarge => WireFaultCode::CursorPageTooLarge,
            Self::CursorTemporalNotSupported => WireFaultCode::CursorTemporalNotSupported,
            Self::UnknownDb => WireFaultCode::UnknownDb,
            Self::UnknownRepo => WireFaultCode::UnknownRepo,
            Self::UnknownTable => WireFaultCode::UnknownTable,
            Self::CursorNotFound => WireFaultCode::CursorNotFound,
            Self::NotFound => WireFaultCode::NotFound,
            Self::AlreadyExists => WireFaultCode::AlreadyExists,
            Self::StillReferenced => WireFaultCode::StillReferenced,
            Self::OnlineExportNotFound => WireFaultCode::OnlineExportNotFound,
            Self::OnlineExportUnavailable => WireFaultCode::OnlineExportUnavailable,
            Self::OnlineExportAlreadyRunning => WireFaultCode::OnlineExportAlreadyRunning,
            Self::OnlineExportScopeUnavailable => WireFaultCode::OnlineExportScopeUnavailable,
            Self::BackupAlreadyRunning => WireFaultCode::BackupAlreadyRunning,
            Self::BackupUnavailable => WireFaultCode::BackupUnavailable,
            Self::MigrationRestartRequired => WireFaultCode::MigrationRestartRequired,
            Self::MigrationStateChanged => WireFaultCode::MigrationStateChanged,
            Self::MigrationResidualLag => WireFaultCode::MigrationResidualLag,
            Self::ReplicationDestinationBound => WireFaultCode::ReplicationDestinationBound,
            Self::ReplicationDestinationQuarantined => {
                WireFaultCode::ReplicationDestinationQuarantined
            }
            Self::PendingCreationBarrier => WireFaultCode::PendingCreationBarrier,
            Self::IndexDrainInProgress => WireFaultCode::IndexDrainInProgress,
            Self::ServerShuttingDown => WireFaultCode::ServerShuttingDown,
            Self::ResultTooLarge => WireFaultCode::ResultTooLarge,
            Self::SchemaMigrationInProgress => WireFaultCode::SchemaMigrationInProgress,
            Self::SchemaMigrationInDoubt => WireFaultCode::SchemaMigrationInDoubt,
            Self::SchemaMigrationChecksumMismatch => WireFaultCode::SchemaMigrationChecksumMismatch,
            Self::SchemaMigrationGap => WireFaultCode::SchemaMigrationGap,
            Self::SchemaMigrationPredecessorMismatch => {
                WireFaultCode::SchemaMigrationPredecessorMismatch
            }
            Self::SchemaMigrationFollowerReadOnly => WireFaultCode::SchemaMigrationFollowerReadOnly,
            Self::SchemaMigrationDurabilityUnavailable => {
                WireFaultCode::SchemaMigrationDurabilityUnavailable
            }
            Self::SchemaMigrationPostconditionFailed => {
                WireFaultCode::SchemaMigrationPostconditionFailed
            }
            Self::SchemaMigrationIdentityMismatch => WireFaultCode::SchemaMigrationIdentityMismatch,
            Self::SchemaMigrationOperationDeferred => {
                WireFaultCode::SchemaMigrationOperationDeferred
            }
            Self::ServerBusy => WireFaultCode::ServerBusy,
            Self::UserExists => WireFaultCode::UserExists,
            Self::TxNotFound => WireFaultCode::TxNotFound,
            Self::TxTooLarge => WireFaultCode::TxTooLarge,
            Self::TxHandleConflict => WireFaultCode::TxHandleConflict,
            Self::Timeout => WireFaultCode::Timeout,
            Self::LockTimeout => WireFaultCode::LockTimeout,
            Self::ReadOnlyReplica => WireFaultCode::ReadOnlyReplica,
            Self::OnlineBackupFollowerReadOnly => WireFaultCode::OnlineBackupFollowerReadOnly,
            Self::PermissionDenied => WireFaultCode::PermissionDenied,
            Self::HmacRequired => WireFaultCode::HmacRequired,
            Self::HmacMismatch => WireFaultCode::HmacMismatch,
            Self::InvalidOwner => WireFaultCode::InvalidOwner,
            Self::BackupInvalidDestination => WireFaultCode::BackupInvalidDestination,
            Self::BackupIoError => WireFaultCode::BackupIoError,
            Self::NestingTooDeep => WireFaultCode::NestingTooDeep,
            Self::MissingRequired => WireFaultCode::MissingRequired,
            Self::TypeMismatch => WireFaultCode::TypeMismatch,
            Self::OutOfRange => WireFaultCode::OutOfRange,
            Self::NotInEnum => WireFaultCode::NotInEnum,
            Self::WrongLength => WireFaultCode::WrongLength,
            Self::TooShort => WireFaultCode::TooShort,
            Self::TooLong => WireFaultCode::TooLong,
            Self::NullNotAllowed => WireFaultCode::NullNotAllowed,
            Self::BadFormat => WireFaultCode::BadFormat,
            Self::CompareViolation => WireFaultCode::CompareViolation,
            Self::FkRequiresIndex => WireFaultCode::FkRequiresIndex,
            Self::UniqueRequiresIndex => WireFaultCode::UniqueRequiresIndex,
            Self::RenameIndexFailed => WireFaultCode::RenameIndexFailed,
            Self::CrossFamilyCollision => WireFaultCode::CrossFamilyCollision,
            Self::RepositoryReplaced => WireFaultCode::RepositoryReplaced,
            Self::GatewayOpDisallowed => WireFaultCode::GatewayOpDisallowed,
            Self::InvalidUsername => WireFaultCode::InvalidUsername,
            Self::TxAlreadyOpen => WireFaultCode::TxAlreadyOpen,
            Self::TxWrongDb => WireFaultCode::TxWrongDb,
            Self::TxWrongRepo => WireFaultCode::TxWrongRepo,
            Self::UnknownRepoScope => WireFaultCode::UnknownRepoScope,
            Self::BufferConfigNoEffect => WireFaultCode::BufferConfigNoEffect,
            Self::CursorIdConflict => WireFaultCode::CursorIdConflict,
            Self::UnsupportedQueryVersion => WireFaultCode::UnsupportedQueryVersion,
            Self::TransactionAborted => WireFaultCode::TransactionAborted,
            Self::TxRollbackOnly => WireFaultCode::TxRollbackOnly,
            Self::AsOfBelowHistoryFloor => WireFaultCode::AsOfBelowHistoryFloor,
        }
    }

    /// The closed classification of a fault code (one-to-one, never collapsing).
    pub const fn from_code(code: WireFaultCode) -> Self {
        match code {
            WireFaultCode::InvalidRequest => Self::InvalidRequest,
            WireFaultCode::UnknownFieldId => Self::UnknownFieldId,
            WireFaultCode::DictionaryMismatch => Self::DictionaryMismatch,
            WireFaultCode::AccessDenied => Self::AccessDenied,
            WireFaultCode::InternerQuotaExceeded => Self::InternerQuotaExceeded,
            WireFaultCode::BadSlot => Self::BadSlot,
            WireFaultCode::Validation => Self::Validation,
            WireFaultCode::UniqueViolation => Self::UniqueViolation,
            WireFaultCode::FkViolation => Self::FkViolation,
            WireFaultCode::UnsupportedOperation => Self::UnsupportedOperation,
            WireFaultCode::Internal => Self::Internal,
            WireFaultCode::ConflictingBinding => Self::ConflictingBinding,
            WireFaultCode::MissingBinding => Self::MissingBinding,
            WireFaultCode::AmbiguousOutput => Self::AmbiguousOutput,
            WireFaultCode::WalDurability => Self::WalDurability,
            WireFaultCode::TxConflict => Self::TxConflict,
            WireFaultCode::VersionConflict => Self::VersionConflict,
            WireFaultCode::WalRequiresReopen => Self::WalRequiresReopen,
            WireFaultCode::WalOutcomeUnknown => Self::WalOutcomeUnknown,
            WireFaultCode::WalRetentionExceeded => Self::WalRetentionExceeded,
            WireFaultCode::CommitAdmissionRefused => Self::CommitAdmissionRefused,
            WireFaultCode::Cancelled => Self::Cancelled,
            WireFaultCode::MigrationFrozen => Self::MigrationFrozen,
            WireFaultCode::CallInTxNotSupported => Self::CallInTxNotSupported,
            WireFaultCode::UnboundParam => Self::UnboundParam,
            WireFaultCode::TxExpired => Self::TxExpired,
            WireFaultCode::SkipAborted => Self::SkipAborted,
            WireFaultCode::AsOfFutureVersion => Self::AsOfFutureVersion,
            WireFaultCode::AsOfReopenRequired => Self::AsOfReopenRequired,
            WireFaultCode::VisibilityFutureVersion => Self::VisibilityFutureVersion,
            WireFaultCode::VisibilityWaitInvalid => Self::VisibilityWaitInvalid,
            WireFaultCode::WriteCommittedVisibilityPending => Self::WriteCommittedVisibilityPending,
            WireFaultCode::ResyncRequired => Self::ResyncRequired,
            WireFaultCode::AsOfVisibilityTimeout => Self::AsOfVisibilityTimeout,
            WireFaultCode::CursorExpired => Self::CursorExpired,
            WireFaultCode::CursorLimitExceeded => Self::CursorLimitExceeded,
            WireFaultCode::CursorPageTooLarge => Self::CursorPageTooLarge,
            WireFaultCode::CursorTemporalNotSupported => Self::CursorTemporalNotSupported,
            WireFaultCode::UnknownDb => Self::UnknownDb,
            WireFaultCode::UnknownRepo => Self::UnknownRepo,
            WireFaultCode::UnknownTable => Self::UnknownTable,
            WireFaultCode::CursorNotFound => Self::CursorNotFound,
            WireFaultCode::NotFound => Self::NotFound,
            WireFaultCode::AlreadyExists => Self::AlreadyExists,
            WireFaultCode::StillReferenced => Self::StillReferenced,
            WireFaultCode::OnlineExportNotFound => Self::OnlineExportNotFound,
            WireFaultCode::OnlineExportUnavailable => Self::OnlineExportUnavailable,
            WireFaultCode::OnlineExportAlreadyRunning => Self::OnlineExportAlreadyRunning,
            WireFaultCode::OnlineExportScopeUnavailable => Self::OnlineExportScopeUnavailable,
            WireFaultCode::BackupAlreadyRunning => Self::BackupAlreadyRunning,
            WireFaultCode::BackupUnavailable => Self::BackupUnavailable,
            WireFaultCode::MigrationRestartRequired => Self::MigrationRestartRequired,
            WireFaultCode::MigrationStateChanged => Self::MigrationStateChanged,
            WireFaultCode::MigrationResidualLag => Self::MigrationResidualLag,
            WireFaultCode::ReplicationDestinationBound => Self::ReplicationDestinationBound,
            WireFaultCode::ReplicationDestinationQuarantined => {
                Self::ReplicationDestinationQuarantined
            }
            WireFaultCode::PendingCreationBarrier => Self::PendingCreationBarrier,
            WireFaultCode::IndexDrainInProgress => Self::IndexDrainInProgress,
            WireFaultCode::ServerShuttingDown => Self::ServerShuttingDown,
            WireFaultCode::ResultTooLarge => Self::ResultTooLarge,
            WireFaultCode::SchemaMigrationInProgress => Self::SchemaMigrationInProgress,
            WireFaultCode::SchemaMigrationInDoubt => Self::SchemaMigrationInDoubt,
            WireFaultCode::SchemaMigrationChecksumMismatch => Self::SchemaMigrationChecksumMismatch,
            WireFaultCode::SchemaMigrationGap => Self::SchemaMigrationGap,
            WireFaultCode::SchemaMigrationPredecessorMismatch => {
                Self::SchemaMigrationPredecessorMismatch
            }
            WireFaultCode::SchemaMigrationFollowerReadOnly => Self::SchemaMigrationFollowerReadOnly,
            WireFaultCode::SchemaMigrationDurabilityUnavailable => {
                Self::SchemaMigrationDurabilityUnavailable
            }
            WireFaultCode::SchemaMigrationPostconditionFailed => {
                Self::SchemaMigrationPostconditionFailed
            }
            WireFaultCode::SchemaMigrationIdentityMismatch => Self::SchemaMigrationIdentityMismatch,
            WireFaultCode::SchemaMigrationOperationDeferred => {
                Self::SchemaMigrationOperationDeferred
            }
            WireFaultCode::ServerBusy => Self::ServerBusy,
            WireFaultCode::UserExists => Self::UserExists,
            WireFaultCode::TxNotFound => Self::TxNotFound,
            WireFaultCode::TxTooLarge => Self::TxTooLarge,
            WireFaultCode::TxHandleConflict => Self::TxHandleConflict,
            WireFaultCode::Timeout => Self::Timeout,
            WireFaultCode::LockTimeout => Self::LockTimeout,
            WireFaultCode::ReadOnlyReplica => Self::ReadOnlyReplica,
            WireFaultCode::OnlineBackupFollowerReadOnly => Self::OnlineBackupFollowerReadOnly,
            WireFaultCode::PermissionDenied => Self::PermissionDenied,
            WireFaultCode::HmacRequired => Self::HmacRequired,
            WireFaultCode::HmacMismatch => Self::HmacMismatch,
            WireFaultCode::InvalidOwner => Self::InvalidOwner,
            WireFaultCode::BackupInvalidDestination => Self::BackupInvalidDestination,
            WireFaultCode::BackupIoError => Self::BackupIoError,
            WireFaultCode::NestingTooDeep => Self::NestingTooDeep,
            WireFaultCode::MissingRequired => Self::MissingRequired,
            WireFaultCode::TypeMismatch => Self::TypeMismatch,
            WireFaultCode::OutOfRange => Self::OutOfRange,
            WireFaultCode::NotInEnum => Self::NotInEnum,
            WireFaultCode::WrongLength => Self::WrongLength,
            WireFaultCode::TooShort => Self::TooShort,
            WireFaultCode::TooLong => Self::TooLong,
            WireFaultCode::NullNotAllowed => Self::NullNotAllowed,
            WireFaultCode::BadFormat => Self::BadFormat,
            WireFaultCode::CompareViolation => Self::CompareViolation,
            WireFaultCode::FkRequiresIndex => Self::FkRequiresIndex,
            WireFaultCode::UniqueRequiresIndex => Self::UniqueRequiresIndex,
            WireFaultCode::RenameIndexFailed => Self::RenameIndexFailed,
            WireFaultCode::CrossFamilyCollision => Self::CrossFamilyCollision,
            WireFaultCode::RepositoryReplaced => Self::RepositoryReplaced,
            WireFaultCode::GatewayOpDisallowed => Self::GatewayOpDisallowed,
            WireFaultCode::InvalidUsername => Self::InvalidUsername,
            WireFaultCode::TxAlreadyOpen => Self::TxAlreadyOpen,
            WireFaultCode::TxWrongDb => Self::TxWrongDb,
            WireFaultCode::TxWrongRepo => Self::TxWrongRepo,
            WireFaultCode::UnknownRepoScope => Self::UnknownRepoScope,
            WireFaultCode::BufferConfigNoEffect => Self::BufferConfigNoEffect,
            WireFaultCode::CursorIdConflict => Self::CursorIdConflict,
            WireFaultCode::UnsupportedQueryVersion => Self::UnsupportedQueryVersion,
            WireFaultCode::TransactionAborted => Self::TransactionAborted,
            WireFaultCode::TxRollbackOnly => Self::TxRollbackOnly,
            WireFaultCode::AsOfBelowHistoryFloor => Self::AsOfBelowHistoryFloor,
        }
    }

    /// The typed wire fault carrying this reason's numeric code.
    pub fn fault(self) -> WireFault {
        WireFault::code(self.code())
    }
}

impl From<WireFaultCode> for TransactionAbortReason {
    fn from(code: WireFaultCode) -> Self {
        Self::from_code(code)
    }
}

impl From<TransactionAbortReason> for WireFaultCode {
    fn from(reason: TransactionAbortReason) -> Self {
        reason.code()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TransactionInfo {
    /// Transaction ID (monotonic per repo).
    pub tx_id: u64,

    /// Numeric outcome: 0 committed, 1 aborted, 2 indeterminate.
    pub status: TransactionStatus,

    /// Human-readable abort diagnostic (null when committed; omitted for
    /// indeterminate, whose `error` is `"wal_outcome_unknown"`).
    ///
    /// Legacy plan-error debug text is distinct from the literal
    /// `"skip_aborted"` plan-level label; commit-time classifications may
    /// also be retained here. Do not parse `reason` for a stable code:
    /// [`Self::abort_code`] is authoritative when present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<WireFault>,

    /// Stable code of the operation that aborted the transaction (for
    /// example `"call_in_tx_not_supported"` or `"skip_aborted"`).
    /// Commit-time classifications use their stable label here when one
    /// exists; this is the authoritative machine-readable abort code.
    ///
    /// Absent when the abort carries no stable code, and for committed and
    /// indeterminate outcomes (neither aborts at the plan level).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub abort_code: Option<u64>,

    /// Published commit error; does not change committed status or abort reason.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<WireFault>,

    /// MVCC snapshot version the tx read from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snapshot_version: Option<u64>,

    /// Committed version for committed outcomes, the ATTEMPTED version (no
    /// success claim) for indeterminate outcomes, absent for aborted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit_version: Option<u64>,

    /// Whether the commit's projections (data → main store, counters,
    /// secondary indexes, HNSW graph) materialized inline on the commit
    /// path.
    ///
    /// Inline projections do not establish repository-prefix visibility.
    /// Inspect `visibility` independently, including on reopen.
    ///
    /// Only meaningful when `status == "committed"`. Defaults to `true`
    /// so payloads serialized before this field existed (and clients
    /// that omit it) deserialize to the fully-materialized common case.
    #[serde(default = "default_materialized")]
    pub materialized: bool,

    /// Required for committed outcomes; absent for aborted outcomes.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub visibility: Option<VisibilityState>,
}

fn default_materialized() -> bool {
    true
}

impl TransactionInfo {
    pub fn committed(
        tx_id: u64,
        snapshot_version: u64,
        commit_version: u64,
        materialized: bool,
    ) -> Self {
        Self {
            tx_id,
            status: TransactionStatus::Committed,
            reason: None,
            abort_code: None,
            error: None,
            snapshot_version: Some(snapshot_version),
            commit_version: Some(commit_version),
            materialized,
            visibility: Some(VisibilityState::Visible),
        }
    }

    pub fn committed_with_error(
        tx_id: u64,
        snapshot_version: u64,
        commit_version: u64,
        materialized: bool,
        error: WireFault,
    ) -> Self {
        let mut info = Self::committed(tx_id, snapshot_version, commit_version, materialized);
        info.error = Some(error);
        info
    }

    /// Abort carrying the typed fault of the operation that aborted the
    /// transaction. The fault is the authoritative classification: `reason`
    /// carries the full fault (repo/path/op slots included when known) and
    /// `abort_code` mirrors its numeric code.
    pub fn aborted(tx_id: u64, fault: WireFault) -> Self {
        Self {
            tx_id,
            status: TransactionStatus::Aborted,
            abort_code: Some(fault.code as u64),
            reason: Some(fault),
            error: None,
            snapshot_version: None,
            commit_version: None,
            // Aborted txs never materialize; default is irrelevant to the
            // client because `status` already disambiguates.
            materialized: true,
            visibility: None,
        }
    }

    /// An indeterminate outcome reports the ATTEMPTED commit version without
    /// claiming success — the `indeterminate` status and the
    /// `wal_outcome_unknown` error carry the uncertainty; WAL replay after
    /// reopen decides (CRC-valid frame = committed at this version;
    /// missing/torn = never written).
    pub fn indeterminate(tx_id: u64, snapshot_version: u64, commit_version: u64) -> Self {
        Self {
            tx_id,
            status: TransactionStatus::Indeterminate,
            reason: None,
            abort_code: None,
            error: Some(WireFault::code(WireFaultCode::WalOutcomeUnknown)),
            snapshot_version: Some(snapshot_version),
            commit_version: Some(commit_version),
            materialized: false,
            visibility: None,
        }
    }

    /// Set the orthogonal visibility observation without changing commit status.
    pub fn with_visibility(mut self, visibility: VisibilityState) -> Self {
        self.visibility = Some(visibility);
        self
    }

    /// Attach the stable code of the operation that aborted the transaction.
    pub fn with_abort_code(mut self, code: u64) -> Self {
        self.abort_code = Some(code);
        self
    }

    /// Abort carrying the closed numeric reason; `reason` and `abort_code`
    /// are both filled from its stable fault code.
    pub fn aborted_reason(tx_id: u64, reason: TransactionAbortReason) -> Self {
        Self::aborted(tx_id, reason.fault())
    }

    /// Closed numeric abort classification: `abort_code` when present and
    /// registered, otherwise the `reason` fault's code.
    pub fn abort_reason(&self) -> Option<TransactionAbortReason> {
        self.abort_code
            .and_then(TransactionAbortReason::from_number)
            .or_else(|| {
                self.reason
                    .as_ref()
                    .map(|fault| TransactionAbortReason::from_code(fault.code))
            })
    }

    pub fn is_visible(&self) -> bool {
        self.is_committed() && self.visibility == Some(VisibilityState::Visible)
    }

    /// Validate the v3 metadata contract, including sampled-prefix arithmetic.
    ///
    /// Enforced: a committed outcome requires `visibility` and no `reason`; an
    /// aborted outcome requires no `visibility`; an indeterminate outcome
    /// requires no `visibility`, no `reason`, and a `commit_version`.
    /// `abort_code` is advisory metadata and never affects validity, so no
    /// existing construction path (including old payloads without the field)
    /// can fail this check because of it.
    pub fn validate(&self) -> Result<(), &'static str> {
        match (self.status, self.visibility) {
            (TransactionStatus::Committed, Some(visibility)) if self.reason.is_none() => {
                visibility.validate()
            }
            (TransactionStatus::Aborted, None) => Ok(()),
            (TransactionStatus::Indeterminate, None)
                if self.reason.is_none() && self.commit_version.is_some() =>
            {
                Ok(())
            }
            _ => Err("malformed transaction visibility metadata"),
        }
    }

    pub fn is_committed(&self) -> bool {
        self.status == TransactionStatus::Committed
    }

    pub fn is_indeterminate(&self) -> bool {
        self.status == TransactionStatus::Indeterminate
    }
}

impl<'de> Deserialize<'de> for TransactionInfo {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        // Decode named fields before enforcing the cross-field v3 invariant.
        #[derive(Deserialize)]
        struct Fields {
            tx_id: u64,
            status: TransactionStatus,
            reason: Option<WireFault>,
            #[serde(default)]
            abort_code: Option<u64>,
            error: Option<WireFault>,
            snapshot_version: Option<u64>,
            commit_version: Option<u64>,
            #[serde(default = "default_materialized")]
            materialized: bool,
            visibility: Option<VisibilityState>,
        }
        let fields = Fields::deserialize(deserializer)?;
        let info = Self {
            tx_id: fields.tx_id,
            status: fields.status,
            reason: fields.reason,
            abort_code: fields.abort_code,
            error: fields.error,
            snapshot_version: fields.snapshot_version,
            commit_version: fields.commit_version,
            materialized: fields.materialized,
            visibility: fields.visibility,
        };
        info.validate().map_err(serde::de::Error::custom)?;
        Ok(info)
    }
}
