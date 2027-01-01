//! What each code of a refusal means: `FAULT_CODE_TEXT` (`errors.ts`). The wire
//! carries no prose, every client has its own.

use shamir_query_types::wire::WireFaultCode;

/// One line for a person or an agent. A new code does not compile without one.
pub(super) fn fault_words(code: WireFaultCode) -> &'static str {
    match code {
        WireFaultCode::InvalidRequest => "Invalid request",
        WireFaultCode::UnknownFieldId => "Unknown field id",
        WireFaultCode::DictionaryMismatch => "Dictionary mismatch",
        WireFaultCode::AccessDenied => "Access denied",
        WireFaultCode::InternerQuotaExceeded => "Interner quota exceeded",
        WireFaultCode::BadSlot => "Bad slot",
        WireFaultCode::Validation => "Validation failed",
        WireFaultCode::UniqueViolation => "Unique violation",
        WireFaultCode::FkViolation => "Foreign key violation",
        WireFaultCode::UnsupportedOperation => "Unsupported operation",
        WireFaultCode::Internal => "Internal error",
        WireFaultCode::ConflictingBinding => "Conflicting binding",
        WireFaultCode::MissingBinding => "Missing binding",
        WireFaultCode::AmbiguousOutput => "Ambiguous output",
        WireFaultCode::WalDurability => "WAL durability failure",
        WireFaultCode::TxConflict => "Transaction conflict",
        WireFaultCode::VersionConflict => "Version conflict",
        WireFaultCode::WalRequiresReopen => "WAL requires reopen",
        WireFaultCode::WalOutcomeUnknown => "WAL outcome unknown",
        WireFaultCode::WalRetentionExceeded => "WAL retention limit exceeded",
        WireFaultCode::CommitAdmissionRefused => "Commit admission refused",
        WireFaultCode::Cancelled => "Cancelled",
        WireFaultCode::CallInTxNotSupported => "Call inside a transaction is not supported",
        WireFaultCode::UnboundParam => "Unbound parameter",
        WireFaultCode::TxExpired => "Transaction expired",
        WireFaultCode::SkipAborted => "Skipped op aborted",
        WireFaultCode::AsOfFutureVersion => "As-of version is in the future",
        WireFaultCode::AsOfReopenRequired => "As-of read requires reopen",
        WireFaultCode::VisibilityFutureVersion => "Visibility version is in the future",
        WireFaultCode::VisibilityWaitInvalid => "Invalid visibility wait",
        WireFaultCode::WriteCommittedVisibilityPending => {
            "Write committed but visibility is pending"
        }
        WireFaultCode::ResyncRequired => "Resynchronization required",
        WireFaultCode::AsOfVisibilityTimeout => "As-of visibility wait timed out",
        WireFaultCode::CursorExpired => "Cursor expired",
        WireFaultCode::CursorLimitExceeded => "Cursor limit exceeded",
        WireFaultCode::CursorPageTooLarge => "Cursor page too large",
        WireFaultCode::CursorTemporalNotSupported => "Cursor temporal navigation not supported",
        WireFaultCode::UnknownDb => "Unknown database",
        WireFaultCode::UnknownRepo => "Unknown repository",
        WireFaultCode::UnknownTable => "Unknown table",
        WireFaultCode::CursorNotFound => "Cursor not found",
        WireFaultCode::NotFound => "Not found",
        WireFaultCode::AlreadyExists => "Already exists",
        WireFaultCode::StillReferenced => "Still referenced",
        WireFaultCode::OnlineExportNotFound => "Online export not found",
        WireFaultCode::OnlineExportUnavailable => "Online export unavailable",
        WireFaultCode::OnlineExportAlreadyRunning => "Online export already running",
        WireFaultCode::OnlineExportScopeUnavailable => "Online export scope unavailable",
        WireFaultCode::BackupAlreadyRunning => "Backup already running",
        WireFaultCode::BackupUnavailable => "Backup unavailable",
        WireFaultCode::ReplicationDestinationBound => "Replication destination bound",
        WireFaultCode::ReplicationDestinationQuarantined => "Replication destination quarantined",
        WireFaultCode::PendingCreationBarrier => "Subscription creation pending",
        WireFaultCode::IndexDrainInProgress => "Index drain in progress",
        WireFaultCode::ServerShuttingDown => "Server shutting down",
        WireFaultCode::ResultTooLarge => "Result too large",
        WireFaultCode::SchemaMigrationInProgress => "A schema migration is in progress",
        WireFaultCode::SchemaMigrationInDoubt => "A schema migration is unresolved",
        WireFaultCode::SchemaMigrationChecksumMismatch => "Schema migration checksum mismatch",
        WireFaultCode::SchemaMigrationGap => "Schema migration ordinal gap",
        WireFaultCode::SchemaMigrationPredecessorMismatch => {
            "Schema migration predecessor mismatch"
        }
        WireFaultCode::SchemaMigrationFollowerReadOnly => {
            "Schema migrations are refused on a follower"
        }
        WireFaultCode::SchemaMigrationDurabilityUnavailable => {
            "Schema migration journal is unavailable"
        }
        WireFaultCode::SchemaMigrationPostconditionFailed => {
            "Schema migration postcondition failed"
        }
        WireFaultCode::SchemaMigrationIdentityMismatch => {
            "Schema migration targets a different database"
        }
        WireFaultCode::SchemaMigrationOperationDeferred => "Schema migration operation is deferred",
        WireFaultCode::ServerBusy => "Server busy",
        WireFaultCode::UserExists => "User already exists",
        WireFaultCode::TxNotFound => "Transaction handle not found",
        WireFaultCode::TxTooLarge => "Transaction too large",
        WireFaultCode::TxHandleConflict => "Transaction handle conflict",
        WireFaultCode::Timeout => "Execution time budget exceeded",
        WireFaultCode::LockTimeout => "Lock timeout",
        WireFaultCode::ReadOnlyReplica => "Node is a read-only replica",
        WireFaultCode::OnlineBackupFollowerReadOnly => {
            "Online backup control is refused on a follower"
        }
        WireFaultCode::PermissionDenied => "Permission denied",
        WireFaultCode::HmacRequired => "HMAC tag required",
        WireFaultCode::HmacMismatch => "HMAC tag mismatch",
        WireFaultCode::InvalidOwner => "Invalid owner or group",
        WireFaultCode::BackupInvalidDestination => "Invalid backup destination",
        WireFaultCode::BackupIoError => "Backup I/O error",
        WireFaultCode::NestingTooDeep => "The request is nested past a server limit; simplify it",
        WireFaultCode::MissingRequired => "Required field missing",
        WireFaultCode::TypeMismatch => "Field type mismatch",
        WireFaultCode::OutOfRange => "Value out of range",
        WireFaultCode::NotInEnum => "Value not in the allowed set",
        WireFaultCode::WrongLength => "Wrong length",
        WireFaultCode::TooShort => "Value too short",
        WireFaultCode::TooLong => "Value too long",
        WireFaultCode::NullNotAllowed => "Null not allowed",
        WireFaultCode::BadFormat => "Bad format",
        WireFaultCode::CompareViolation => "Field comparison violated",
        WireFaultCode::FkRequiresIndex => "Foreign key requires an index",
        WireFaultCode::UniqueRequiresIndex => "Unique rule requires an index",
        WireFaultCode::RenameIndexFailed => "Index rename failed",
        WireFaultCode::CrossFamilyCollision => "Index name exists in several index families",
        WireFaultCode::RepositoryReplaced => "Repository replaced while the batch was running",
        WireFaultCode::GatewayOpDisallowed => "Operation not allowed from a function",
        WireFaultCode::InvalidUsername => "Invalid username",
        WireFaultCode::TxAlreadyOpen => "A transaction is already open",
        WireFaultCode::TxWrongDb => "Transaction belongs to another database",
        WireFaultCode::TxWrongRepo => "Transaction belongs to another repository",
        WireFaultCode::UnknownRepoScope => "Repository missing from the request scopes",
        WireFaultCode::BufferConfigNoEffect => "Buffer configuration would have no effect",
        WireFaultCode::CursorIdConflict => "Cursor id conflict",
        WireFaultCode::UnsupportedQueryVersion => "Unsupported query language version",
        WireFaultCode::TransactionAborted => "Transaction aborted",
        WireFaultCode::TxRollbackOnly => "Roll back the transaction and start again",
        WireFaultCode::AsOfBelowHistoryFloor => "As-of point is older than the kept history",
        WireFaultCode::TableRenameInProgress => {
            "Table is frozen while a rename is in progress; retry after it completes"
        }
        _ => "Unknown server fault; the request outcome is not stated",
    }
}
