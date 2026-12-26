//! Client-side prose of the server's typed faults.

use shamir_query_types::wire::{WireFault, WireFaultCode};

/// One-line prose meaning of each stable fault code. The client-side
/// rendering never relies on server text, so every code names itself in
/// words here; the message is NEVER empty even when no structured member
/// is present.
pub fn fault_words(code: WireFaultCode) -> &'static str {
    match code {
        WireFaultCode::InvalidRequest => "the request was refused as invalid",
        WireFaultCode::UnknownFieldId => "the request named a field id this database does not know",
        WireFaultCode::DictionaryMismatch => "the wire dictionary does not match the server's",
        WireFaultCode::AccessDenied => "the caller is not allowed to perform this operation",
        WireFaultCode::InternerQuotaExceeded => "the interner quota was exceeded",
        WireFaultCode::BadSlot => "an operation slot is malformed or out of range",
        WireFaultCode::Validation => "a limit, timeout or validation rule refused the request",
        WireFaultCode::UniqueViolation => "a uniqueness constraint was violated",
        WireFaultCode::FkViolation => "a foreign-key constraint was violated",
        WireFaultCode::UnsupportedOperation => "the requested operation is not supported here",
        WireFaultCode::Internal => "an internal server error occurred",
        WireFaultCode::ConflictingBinding => "a parameter binding conflicts with another",
        WireFaultCode::MissingBinding => "a required parameter binding is missing",
        WireFaultCode::AmbiguousOutput => "an output name is ambiguous",
        WireFaultCode::WalDurability => "the write-ahead log could not confirm durability",
        WireFaultCode::TxConflict => "the transaction conflicted with concurrent work",
        WireFaultCode::VersionConflict => "an optimistic version check conflicted",
        WireFaultCode::WalRequiresReopen => "the repository must be reopened after a WAL event",
        WireFaultCode::WalOutcomeUnknown => "the commit outcome is unknown; reopen to resolve",
        WireFaultCode::WalRetentionExceeded => "the WAL retention limit was exceeded",
        WireFaultCode::CommitAdmissionRefused => "the commit was refused by admission control",
        WireFaultCode::Cancelled => "the operation was cancelled",
        WireFaultCode::MigrationFrozen => "the table is frozen by a schema migration",
        WireFaultCode::CallInTxNotSupported => "this call is not supported inside a transaction",
        WireFaultCode::UnboundParam => "a parameter was used without a bound value",
        WireFaultCode::TxExpired => "the transaction expired",
        WireFaultCode::SkipAborted => "a conditional skip aborted the operation",
        WireFaultCode::AsOfFutureVersion => {
            "the requested as-of version is ahead of the repository's history"
        }
        WireFaultCode::AsOfReopenRequired => "the as-of read requires reopening the repository",
        WireFaultCode::VisibilityFutureVersion => {
            "the visibility target version is ahead of the commit history"
        }
        WireFaultCode::VisibilityWaitInvalid => "the visibility wait request was invalid",
        WireFaultCode::WriteCommittedVisibilityPending => {
            "the write committed; visibility is still pending and the write must never be resent"
        }
        WireFaultCode::ResyncRequired => "the repository is quarantined and requires a resync",
        WireFaultCode::AsOfVisibilityTimeout => "the bounded as-of visibility wait timed out",
        WireFaultCode::CursorExpired => "the pagination cursor expired",
        WireFaultCode::CursorLimitExceeded => "the cursor limit was exceeded",
        WireFaultCode::CursorPageTooLarge => "the requested page exceeds the cursor page limit",
        WireFaultCode::CursorTemporalNotSupported => {
            "temporal (as-of) cursors are not supported here"
        }
        WireFaultCode::UnknownDb => {
            "the selected database was not found; correct or refresh the database selection"
        }
        WireFaultCode::UnknownRepo => {
            "the selected repository was not found; correct or refresh the repository selection"
        }
        WireFaultCode::UnknownTable => {
            "the table was not found; refresh schema metadata or correct the table"
        }
        WireFaultCode::CursorNotFound => {
            "the cursor handle was not found; discard it and recreate the query if appropriate"
        }
        WireFaultCode::NotFound => {
            "the requested object was not found; refresh the relevant admin object or operation handle"
        }
        WireFaultCode::AlreadyExists => {
            "the object already exists; inspect it or use the supported idempotent form"
        }
        WireFaultCode::StillReferenced => {
            "the object is still referenced; remove dependencies or explicitly request permitted cascading"
        }
        WireFaultCode::OnlineExportNotFound => {
            "the online export job was not found; discard the stale export handle"
        }
        WireFaultCode::OnlineExportUnavailable => {
            "online export is unavailable; check server configuration, transport or feature availability"
        }
        WireFaultCode::OnlineExportAlreadyRunning => {
            "an online export job is already running; inspect or wait for the existing job"
        }
        WireFaultCode::OnlineExportScopeUnavailable => {
            "the export scope is temporarily unavailable; refresh the scope or retry later with bounded backoff"
        }
        WireFaultCode::BackupAlreadyRunning => {
            "a backup is already running; inspect or wait for the existing backup"
        }
        WireFaultCode::BackupUnavailable => {
            "backup is unavailable; check backup configuration or node capability"
        }
        WireFaultCode::MigrationRestartRequired => {
            "the migration requires a restart through the supported recovery procedure"
        }
        WireFaultCode::MigrationStateChanged => {
            "the migration state changed; refresh migration state before deciding the next action"
        }
        WireFaultCode::MigrationResidualLag => {
            "migration shadow lag remains; retry the migration commit after catch-up"
        }
        WireFaultCode::ReplicationDestinationBound => {
            "the replication destination is bound; resolve the replication binding before lifecycle changes"
        }
        WireFaultCode::ReplicationDestinationQuarantined => {
            "the replication destination is quarantined; perform the required quarantine recovery"
        }
        WireFaultCode::PendingCreationBarrier => {
            "the subscription has an unfinished creation barrier; complete or remove the unfinished creation"
        }
        WireFaultCode::IndexDrainInProgress => {
            "an index lifecycle transition is draining; wait for it before retrying"
        }
        WireFaultCode::ServerShuttingDown => {
            "the server is shutting down; reconnect or select another server and reconcile writes before replay"
        }
        WireFaultCode::ResultTooLarge => {
            "the result is too large; reduce the result size, projection or page size"
        }
        WireFaultCode::SchemaMigrationInProgress => {
            "a schema migration is in progress; retry after it completes"
        }
        WireFaultCode::SchemaMigrationInDoubt => {
            "a schema migration is unresolved; read status and recover it"
        }
        WireFaultCode::SchemaMigrationChecksumMismatch => {
            "a migration body differs from the recorded one"
        }
        WireFaultCode::SchemaMigrationGap => {
            "the migration ordinals are not contiguous with the journal"
        }
        WireFaultCode::SchemaMigrationPredecessorMismatch => {
            "the expected predecessor is not the journal head; read status"
        }
        WireFaultCode::SchemaMigrationFollowerReadOnly => {
            "a follower refuses schema migrations; use the primary"
        }
        WireFaultCode::SchemaMigrationDurabilityUnavailable => {
            "the migration journal could not be read or made durable"
        }
        WireFaultCode::SchemaMigrationPostconditionFailed => {
            "a migration operation failed its postcondition"
        }
        WireFaultCode::SchemaMigrationIdentityMismatch => {
            "the migration targets a different database identity"
        }
        WireFaultCode::SchemaMigrationOperationDeferred => {
            "the migration operation is deferred by this server"
        }
        WireFaultCode::ServerBusy => {
            "the server is busy and refused this operation; retry after a backoff"
        }
        WireFaultCode::UserExists => "a user with this name already exists",
        WireFaultCode::TxNotFound => {
            "the transaction handle is not open; begin a new transaction"
        }
        WireFaultCode::TxTooLarge => {
            "the transaction exceeded its staged size cap and was rolled back"
        }
        WireFaultCode::TxHandleConflict => {
            "the new transaction handle collided; begin again"
        }
        WireFaultCode::Timeout => {
            "the execution time budget was exceeded"
        }
        WireFaultCode::LockTimeout => {
            "locks were not acquired within the timeout"
        }
        WireFaultCode::ReadOnlyReplica => {
            "this node is a read-only replica; write on the leader"
        }
        WireFaultCode::OnlineBackupFollowerReadOnly => {
            "a follower refuses online backup start and cancel; use the leader"
        }
        WireFaultCode::PermissionDenied => {
            "the session lacks the privilege this operation requires"
        }
        WireFaultCode::HmacRequired => {
            "the destructive operation carries no HMAC tag"
        }
        WireFaultCode::HmacMismatch => {
            "the HMAC tag does not match the request"
        }
        WireFaultCode::InvalidOwner => {
            "the named owner or group is not acceptable"
        }
        WireFaultCode::BackupInvalidDestination => {
            "the server refused the backup destination"
        }
        WireFaultCode::BackupIoError => {
            "the backup failed on an I/O error on the server"
        }
        WireFaultCode::NestingTooDeep => {
            "the request is nested past a server limit; simplify it"
        }
        WireFaultCode::MissingRequired => {
            "a required field is missing"
        }
        WireFaultCode::TypeMismatch => {
            "a field has the wrong type"
        }
        WireFaultCode::OutOfRange => {
            "a number is outside the allowed range"
        }
        WireFaultCode::NotInEnum => {
            "a value is not one of the allowed values"
        }
        WireFaultCode::WrongLength => {
            "a value does not have the required length"
        }
        WireFaultCode::TooShort => {
            "a value is shorter than allowed"
        }
        WireFaultCode::TooLong => {
            "a value is longer than allowed"
        }
        WireFaultCode::NullNotAllowed => {
            "a field does not accept null"
        }
        WireFaultCode::BadFormat => {
            "a value does not have the required format"
        }
        WireFaultCode::CompareViolation => {
            "a comparison between fields of the record does not hold"
        }
        WireFaultCode::FkRequiresIndex => {
            "the referenced field needs an index before a foreign key can use it"
        }
        WireFaultCode::UniqueRequiresIndex => {
            "the field needs an index before it can be declared unique"
        }
        WireFaultCode::RenameIndexFailed => {
            "the index could not be renamed"
        }
        WireFaultCode::CrossFamilyCollision => {
            "the index name exists in several index families; drop it first"
        }
        WireFaultCode::RepositoryReplaced => {
            "the repository was replaced while the batch was running"
        }
        WireFaultCode::GatewayOpDisallowed => {
            "a function may not run this operation"
        }
        WireFaultCode::InvalidUsername => {
            "the username is not acceptable"
        }
        WireFaultCode::TxAlreadyOpen => {
            "the session already has an open transaction"
        }
        WireFaultCode::TxWrongDb => {
            "the transaction belongs to another database"
        }
        WireFaultCode::TxWrongRepo => {
            "the transaction belongs to another repository"
        }
        WireFaultCode::UnknownRepoScope => {
            "field ids were sent for a repository without its scope"
        }
        WireFaultCode::BufferConfigNoEffect => {
            "the buffer configuration would have no effect"
        }
        WireFaultCode::CursorIdConflict => {
            "the cursor id is already in use"
        }
        WireFaultCode::UnsupportedQueryVersion => {
            "the server does not support this query language version"
        }
        WireFaultCode::TransactionAborted => {
            "the transaction was aborted"
        }
        WireFaultCode::TxRollbackOnly => "roll back the transaction and start again",
        WireFaultCode::AsOfBelowHistoryFloor => "the as-of point is older than the kept history",
    }
}

/// The member-9 bound in a `ClientError::Db` message (`... limit=<n>`), for a
/// binding that re-encodes the rendered error as a typed fault.
pub fn rendered_limit(message: &str) -> Option<u64> {
    let (_, rest) = message.rsplit_once(" limit=")?;
    rest.split(' ').next()?.parse().ok()
}

/// `code path=[id,…]` of one nested fault.
fn leaf_summary(fault: &shamir_query_types::wire::WireFault) -> String {
    let mut summary = fault.code.label().to_owned();
    if let Some(path) = &fault.path {
        let segments: Vec<String> = path
            .segments()
            .iter()
            .map(|id| id.get().to_string())
            .collect();
        summary.push_str(&format!(" path=[{}]", segments.join(",")));
    }
    summary
}

/// The fault of a reply when it says more than its code: a field path, nested
/// faults or the refused operation.
pub(crate) fn detailed_fault(fault: Box<WireFault>) -> Option<Box<WireFault>> {
    (fault.path.is_some() || fault.faults.is_some() || fault.op_trace.is_some()).then_some(fault)
}

/// Typed `WireFault` rendering (FK1 §15): the SDK renders prose locally
/// from the structured fault — no persisted server text travels. Returns
/// the stable `(code, message)` pair the public `ClientError::Db` shape
/// has always carried; the numeric code value is unchanged. The message
/// names the code and every present member; it is never empty.
pub(crate) fn render_fault(fault: &shamir_query_types::wire::WireFault) -> (String, String) {
    let code = fault.code.label();
    let mut detail = String::new();
    if let Some(repo) = fault.repo {
        detail.push_str(&format!(" repo={repo}"));
    }
    if let Some(path) = &fault.path {
        let segments: Vec<String> = path
            .segments()
            .iter()
            .map(|id| id.get().to_string())
            .collect();
        detail.push_str(&format!(" path=[{}]", segments.join(",")));
    }
    if let Some(trace) = &fault.op_trace {
        let slots: Vec<String> = trace.iter().map(|slot| slot.0.to_string()).collect();
        detail.push_str(&format!(" ops=[{}]", slots.join(",")));
    }
    if let Some(row) = fault.row_index {
        detail.push_str(&format!(" row={row}"));
    }
    if let Some(column) = fault.column {
        detail.push_str(&format!(" column={}", column.0));
    }
    if let Some(iteration) = fault.iteration_index {
        detail.push_str(&format!(" iteration={iteration}"));
    }
    if let Some(member) = fault.grammar_member {
        detail.push_str(&format!(" member={member}"));
    }
    if let Some(limit) = fault.numeric_limit {
        detail.push_str(&format!(" limit={limit}"));
    }
    if let Some(leaves) = &fault.faults {
        let leaves: Vec<String> = leaves.iter().map(leaf_summary).collect();
        detail.push_str(&format!(" leaves=[{}]", leaves.join("; ")));
    }
    let message = format!("{} ({}){}", fault_words(fault.code), code, detail);
    (code.to_owned(), message)
}
