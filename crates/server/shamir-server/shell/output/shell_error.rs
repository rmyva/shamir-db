//! Typed shell errors: stable code, fixed message, exit class and whether a
//! repeat makes sense, of each.

use shamir_client::{fault_is_retryable, fault_words};
use shamir_query_types::wire::WireFaultCode;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ShellError {
    Usage,
    /// A refused obsolete profile field, named by a fixed Copy enum
    /// (never carries input text).
    ObsoleteProfileField(ObsoleteProfileField),
    OutputVersion,
    MissingTty,
    Connection,
    /// The connection was lost while the command waited on it.
    ConnectionLost,
    /// The connection was lost behind a sent write, which may have run.
    WriteLost,
    Authentication,
    ChallengeLayout,
    Denied,
    Server,
    /// A wire refusal without a variant of its own: its stable code and the
    /// SDK's local words.
    Fault(WireFaultCode),
    /// The server closed the login without a reason; `retryable` when that
    /// was before the challenge.
    LoginRefused {
        retryable: bool,
    },
    /// `rate_limited`: refused before the request ran.
    RateLimited,
    /// Typed peer refusal `not_found` (the P2 exact-key point read missed).
    NotFound,
    /// Typed peer refusal `unknown_table`: the addressed table does not
    /// exist (P2 point read).
    UnknownTable,
    /// Typed peer refusal `resync_required`: the repository is in
    /// replication quarantine; retryable only after a reseed.
    ResyncRequired,
    /// Typed peer refusal `result_too_large`: the encoded response is over
    /// the server's byte cap.
    ResultTooLarge,
    ProjectionLimit,
    Unsupported,
    Plaintext,
    /// `data get` KEY that is not a well-formed Base58 `RecordId` (typed,
    /// refused pre-connect after the auth-kind gate).
    InvalidRecordId,
    /// `data head` local monotonic projection budget expired after the
    /// request was sent: outcome unknown, never a partial success.
    HeadWallTime,
    Deferred,
    Resume,
    MissingPin,
    PinMismatch,
    InvalidProfile,
    InsecureProfile,
    InvalidSecret,
    InsecureSecret,
    /// Windows-only: `--secret-fd` is refused there (Unix reads the fd).
    #[cfg(windows)]
    SecretFdWindows,
    ArgvSecret,
    SecretTerminal,
    SecretTooLong,
    SecretSourceConflict,
    Timeout,
    Interrupted,
    /// `chmod`/`chown`/`chgrp` addressed the resource root, which the shell
    /// never mutates.
    RootMutation,
    /// A state-changing command was answered neither with `--yes` nor with
    /// an interactive `yes`.
    ConfirmationRequired,
    /// `chmod` MODE is not a one-to-four digit octal literal at most
    /// `0o7777`.
    InvalidMode,
    /// The named owner or group does not exist in the observed directory.
    UnknownPrincipal,
    /// A user-drop confirmation did not exactly match the stored spelling.
    StoredNameMismatch,
    /// A rights mutation named an owner or group id the server does not
    /// know (`invalid_owner`).
    InvalidOwner,
    /// A signed rights mutation carried a tag that does not match the
    /// canonical bytes (`hmac_mismatch`).
    HmacMismatch,
    /// A rights mutation reached the server without a tag the destructive-op
    /// gate accepts (`hmac_required`).
    HmacRequired,
    /// A mutation addressed a database that does not exist (`unknown_db`).
    UnknownDb,
    /// The access tree is larger than the shell's whole-tree projection
    /// budget (`group tree` / `group members`); `rights show` is unaffected.
    TreeTooLarge,
    /// The node is a read-only replica and refuses this write
    /// (`read_only_replica`).
    ReadOnlyReplica,
    /// The request was cancelled by another operator before it finished
    /// (`cancelled`): its effects may be partial.
    Cancelled,
    /// The request is nested past a server bound (`nesting_too_deep`).
    NestingTooDeep,
    /// `backup start` was refused because another online copy already runs on
    /// this node (`backup_already_running`).
    BackupAlreadyRunning,
    /// The server refused the `--to` destination (`backup_invalid_destination`):
    /// the path is passed unmodified and the server's own validation decides.
    BackupInvalidDestination,
    /// The node has no online-copy facility configured (`backup_unavailable`).
    BackupUnavailable,
    /// The node is a follower: node-local copy start/cancel are refused there
    /// (`online_backup_follower_read_only`).
    OnlineBackupFollowerReadOnly,
    /// The node is a follower: application-schema status is refused there
    /// (`schema_migration_follower_read_only`).
    SchemaMigrationFollowerReadOnly,
    /// `schema_migration_in_progress`: a migration runner holds the database.
    SchemaMigrationInProgress,
    /// `schema_migration_in_doubt`: the migration journal is unresolved.
    SchemaMigrationInDoubt,
    /// `schema_migration_checksum_mismatch`: a migration body drifted from the journal.
    SchemaMigrationChecksumMismatch,
    /// `schema_migration_gap`: the migration ordinals are not contiguous.
    SchemaMigrationGap,
    /// `schema_migration_predecessor_mismatch`: the expected predecessor is not the journal head.
    SchemaMigrationPredecessorMismatch,
    /// `schema_migration_durability_unavailable`: the journal could not be read or made durable.
    SchemaMigrationDurabilityUnavailable,
    /// `schema_migration_postcondition_failed`: an operation did not reach its expected state.
    SchemaMigrationPostconditionFailed,
    /// `schema_migration_identity_mismatch`: the request names another database identity.
    SchemaMigrationIdentityMismatch,
    /// `schema_migration_operation_deferred`: this server cannot run the operation safely.
    SchemaMigrationOperationDeferred,
    /// An I/O error inside the online-backup runner (`backup_io_error`).
    BackupIo,
    /// An online export was refused because the shared export slot is busy.
    ExportBusy,
    /// The export runner is unavailable or not configured.
    ExportUnavailable,
    /// Batch export status/cancel cannot address a job started in another session.
    ExportSessionOnly,
    /// No export job is visible to this session.
    ExportNotFound,
    /// The session is no longer valid; a fresh login is required.
    PrimaryLoginRequired,
    /// The private key material is invalid.
    InvalidCredential,
    /// Another account can read or change the `--key-file`.
    KeyFileExposed,
    /// A private key is accepted only from --key-file or the no-echo
    /// prompt; any other secret source is refused.
    KeySourceRequired,
    /// `password change` without a valid `--active-keys`.
    ActiveKeysRequired,
    /// `password change` with no prompt or stdin to read the passwords from.
    PasswordSource,
    /// The new password was not repeated identically at the prompt.
    PasswordMismatch,
    /// The new password does not meet the password policy.
    PasswordPolicy,
    /// A server refusal may have partial effects; retain only a known stable code.
    OutcomeUnknownWithCode(Option<WireFaultCode>),
    /// The reply was lost and the request outcome is unknown.
    OutcomeUnknown,
    /// A command document is not in the documented form; the reason is
    /// printed on stderr.
    InvalidDocument,
    /// Interactive mode reads a document only from `--file`.
    DocumentRequired,
    /// The command needs the session of interactive mode.
    InteractiveOnly,
    /// The command does not fit the state of the interactive transaction.
    TransactionState,
    /// The transaction was not committed; `retryable` by its abort reason.
    TransactionAborted {
        retryable: bool,
    },
    /// `tx_rollback_only`: a refused batch left writes staged.
    TransactionRollbackOnly,
    /// An output file exists already or cannot be written.
    OutputFile,
}

/// Obsolete profile field recognised by name; no value is ever echoed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ObsoleteProfileField {
    CaPath,
    Token,
    TokenPath,
    TokenFile,
    TokenEnv,
    Ticket,
    ResumeTicket,
    Password,
    Secret,
    PrivateKey,
    KeyHex,
    Seed,
}

impl ObsoleteProfileField {
    pub(in crate::shell) const fn message(self) -> &'static str {
        match self {
            Self::CaPath => "the profile field `ca_path` is no longer supported; remove it",
            Self::Token => "the profile field `token` is no longer supported; remove it",
            Self::TokenPath => "the profile field `token_path` is no longer supported; remove it",
            Self::TokenFile => "the profile field `token_file` is no longer supported; remove it",
            Self::TokenEnv => "the profile field `token_env` is no longer supported; remove it",
            Self::Ticket => "the profile field `ticket` is no longer supported; remove it",
            Self::ResumeTicket => {
                "the profile field `resume_ticket` is no longer supported; remove it"
            }
            Self::Password => {
                "the profile field `password` is no longer supported; store no secret in a profile"
            }
            Self::Secret => {
                "the profile field `secret` is no longer supported; store no secret in a profile"
            }
            Self::PrivateKey => {
                "the profile field `private_key` is no longer supported; \
                 store no secret in a profile"
            }
            Self::KeyHex => {
                "the profile field `key_hex` is no longer supported; store no secret in a profile"
            }
            Self::Seed => {
                "the profile field `seed` is no longer supported; store no secret in a profile"
            }
        }
    }
}

impl ShellError {
    /// Stable machine code; never a verbatim server string.
    pub(in crate::shell) fn code(self) -> &'static str {
        match self {
            ShellError::Usage => "usage",
            ShellError::InvalidDocument => "invalid_document",
            ShellError::DocumentRequired => "document_required",
            ShellError::InteractiveOnly => "interactive_only",
            ShellError::TransactionState => "transaction_state",
            ShellError::TransactionAborted { .. } => "transaction_aborted",
            ShellError::Fault(code) => code.label(),
            ShellError::LoginRefused { .. } => "login_refused",
            ShellError::RateLimited => "rate_limited",
            ShellError::TransactionRollbackOnly => "tx_rollback_only",
            ShellError::OutputFile => "output_file_refused",
            ShellError::ObsoleteProfileField(_) => "obsolete_profile_field",
            ShellError::PrimaryLoginRequired => "primary_login_required",
            ShellError::InvalidCredential => "invalid_credential",
            ShellError::KeyFileExposed => "insecure_key_file",
            ShellError::KeySourceRequired => "key_source_required",
            ShellError::ActiveKeysRequired => "active_keys_required",
            ShellError::PasswordSource => "password_source_required",
            ShellError::PasswordMismatch => "password_mismatch",
            ShellError::PasswordPolicy => "password_policy",
            ShellError::OutputVersion => "unsupported_output_version",
            ShellError::MissingTty => "interactive_mode_unavailable",
            ShellError::Connection => "connection_failed",
            ShellError::ConnectionLost => "connection_lost",
            ShellError::Authentication => "authentication_failed",
            ShellError::ChallengeLayout => "challenge_layout_invalid",
            ShellError::Denied => "permission_denied",
            ShellError::Server => "server_error",
            ShellError::NotFound => "not_found",
            ShellError::UnknownTable => "unknown_table",
            ShellError::ResyncRequired => "resync_required",
            ShellError::ResultTooLarge => "result_too_large",
            ShellError::ProjectionLimit => "projection_limit",
            ShellError::Unsupported => "unsupported",
            ShellError::Plaintext => "plaintext_refused",
            ShellError::InvalidRecordId => "invalid_record_id",
            ShellError::HeadWallTime => "head_wall_time",
            ShellError::Deferred => "deferred",
            ShellError::Resume => "resume_refused",
            ShellError::MissingPin => "missing_pin",
            ShellError::PinMismatch => "pin_mismatch",
            ShellError::InvalidProfile => "invalid_profile",
            ShellError::InsecureProfile => "insecure_profile",
            ShellError::InvalidSecret => "invalid_secret",
            ShellError::InsecureSecret => "insecure_secret",
            #[cfg(windows)]
            ShellError::SecretFdWindows => "secret_fd_windows",
            ShellError::ArgvSecret => "secret_on_argv_refused",
            ShellError::SecretTerminal => "secret_prompt_unavailable",
            ShellError::SecretTooLong => "secret_too_long",
            ShellError::SecretSourceConflict => "secret_source_conflict",
            ShellError::Timeout => "timeout_outcome_unknown",
            ShellError::OutcomeUnknownWithCode(_)
            | ShellError::OutcomeUnknown
            | ShellError::WriteLost => "outcome_unknown",
            ShellError::Interrupted => "interrupted",
            ShellError::RootMutation => "root_mutation_refused",
            ShellError::ConfirmationRequired => "confirmation_required",
            ShellError::InvalidMode => "invalid_mode",
            ShellError::UnknownPrincipal => "unknown_principal",
            ShellError::StoredNameMismatch => "stored_name_mismatch",
            ShellError::InvalidOwner => "invalid_owner",
            ShellError::HmacMismatch => "hmac_mismatch",
            ShellError::HmacRequired => "hmac_required",
            ShellError::UnknownDb => "unknown_db",
            ShellError::TreeTooLarge => "tree_too_large",
            ShellError::ReadOnlyReplica => "read_only_replica",
            ShellError::Cancelled => "cancelled",
            ShellError::NestingTooDeep => "nesting_too_deep",
            ShellError::BackupAlreadyRunning => "backup_already_running",
            ShellError::BackupInvalidDestination => "backup_invalid_destination",
            ShellError::BackupUnavailable => "backup_unavailable",
            ShellError::OnlineBackupFollowerReadOnly => "online_backup_follower_read_only",
            ShellError::SchemaMigrationFollowerReadOnly => "schema_migration_follower_read_only",
            ShellError::SchemaMigrationInProgress => "schema_migration_in_progress",
            ShellError::SchemaMigrationInDoubt => "schema_migration_in_doubt",
            ShellError::SchemaMigrationChecksumMismatch => "schema_migration_checksum_mismatch",
            ShellError::SchemaMigrationGap => "schema_migration_gap",
            ShellError::SchemaMigrationPredecessorMismatch => {
                "schema_migration_predecessor_mismatch"
            }
            ShellError::SchemaMigrationDurabilityUnavailable => {
                "schema_migration_durability_unavailable"
            }
            ShellError::SchemaMigrationPostconditionFailed => {
                "schema_migration_postcondition_failed"
            }
            ShellError::SchemaMigrationIdentityMismatch => "schema_migration_identity_mismatch",
            ShellError::SchemaMigrationOperationDeferred => "schema_migration_operation_deferred",
            ShellError::BackupIo => "backup_io_error",
            ShellError::ExportBusy => "online_export_already_running",
            ShellError::ExportSessionOnly => "export_session_only",
            ShellError::ExportUnavailable => "online_export_unavailable",
            ShellError::ExportNotFound => "online_export_not_found",
        }
    }

    /// Whether this refusal has a known server code to place beside `outcome_unknown`.
    pub(in crate::shell) fn server_code(self) -> Option<&'static str> {
        match self {
            ShellError::OutcomeUnknownWithCode(Some(code)) => Some(code.label()),
            ShellError::OutcomeUnknownWithCode(None) => None,
            _ => None,
        }
    }

    /// Fixed local message; design §3.2/§3.3 inventory strings verbatim
    /// where one exists.
    pub(in crate::shell) fn message(self) -> &'static str {
        match self {
            ShellError::Usage => "invalid command usage",
            ShellError::InvalidDocument => {
                "the document is not in the documented form; the reason is on stderr"
            }
            ShellError::DocumentRequired => "interactive mode reads a document only from --file",
            ShellError::InteractiveOnly => {
                "this command needs the session of interactive mode"
            }
            ShellError::TransactionState => {
                "tx begin needs no open transaction; tx commit, tx rollback and data inside a \
                 transaction need one open on the same database"
            }
            ShellError::TransactionAborted { .. } => "the transaction was not committed",
            ShellError::Fault(code) => fault_words(code),
            ShellError::LoginRefused { .. } => {
                "the server closed the login without a reason: it limits the login rate, locks out repeated failures and caps sessions per account; wait before repeating"
            }
            ShellError::RateLimited => {
                "too many requests; the server refused this one before running it"
            }
            ShellError::TransactionRollbackOnly => {
                "an earlier batch left the transaction partly applied; run tx rollback and start again"
            }
            ShellError::OutputFile => "the output file exists already or cannot be written",
            ShellError::ObsoleteProfileField(field) => field.message(),
            ShellError::PrimaryLoginRequired => "the session is no longer valid; log in again",
            ShellError::InvalidCredential => "the private key is invalid",
            ShellError::KeyFileExposed => {
                "other users can read or change the key file; it was not used. Restrict it to \
                 your own account"
            }
            ShellError::KeySourceRequired => {
                "a private key is read only from --key-file or the no-echo prompt; an argument \
                 or other secret source is refused"
            }
            ShellError::ActiveKeysRequired => {
                "password change needs --active-keys keep_active (the login keys stay usable) or \
                 --active-keys revoke_all (every login key is revoked); there is no default"
            }
            ShellError::PasswordSource => {
                "password change reads the current and the new password only from the no-echo \
                 prompt (--secret-prompt) or --secret-stdin"
            }
            ShellError::PasswordMismatch => "the repeated new password does not match",
            ShellError::PasswordPolicy => {
                "the new password is refused: it needs 12 to 1024 characters, not only \
                 whitespace and not one repeated character"
            }
            ShellError::OutputVersion => "unsupported --output-version value; only 1 is supported",
            ShellError::MissingTty => {
                "interactive mode requires a terminal on stdin and stdout; use the single-command batch form after --"
            }
            ShellError::Connection => "connection to the server failed",
            ShellError::ConnectionLost => "the connection to the server was lost",
            ShellError::WriteLost => {
                "the connection was lost after the request was sent; it may have been applied"
            }
            ShellError::Authentication => "authentication failed",
            ShellError::ChallengeLayout => "server sent an invalid SCRAM challenge layout",
            ShellError::Denied => "permission denied by the server",
            ShellError::Server => "the operation failed on the server",
            ShellError::NotFound => "the addressed resource was not found",
            ShellError::UnknownTable => "table is unavailable",
            ShellError::ResyncRequired => "the repository is in replication quarantine; a reseed is required",
            ShellError::ResultTooLarge => "the encoded response exceeds the server's result-size cap",
            ShellError::ProjectionLimit => "the record could not be projected to the output schema",
            ShellError::Unsupported => {
                "the requested command, transport or authentication combination is not supported"
            }
            ShellError::Plaintext => {
                "refusing plaintext admin connection; use TLS TCP, WSS, or local IPC"
            }
            ShellError::InvalidRecordId => {
                "the KEY is not a valid Base58 record id"
            }
            ShellError::HeadWallTime => {
                "the read exceeded its local wall-time budget after send; its outcome is unknown and no result is reported"
            }
            ShellError::Deferred => "browser profile is deferred",
            ShellError::Resume => "session resume is never used by the admin shell; log in fresh",
            ShellError::MissingPin => {
                "SCRAM server identity pin is required; configure a verified pin in the profile"
            }
            ShellError::PinMismatch => {
                "server identity pin does not match the verified pin in the profile"
            }
            ShellError::InvalidProfile => "the connection profile is invalid",
            ShellError::InsecureProfile => {
                "the connection profile location failed the security checks"
            }
            ShellError::InvalidSecret => "the secret could not be read",
            ShellError::InsecureSecret => {
                "the requested secret source is refused; use --secret-stdin, --secret-fd, or --secret-env"
            }
            #[cfg(windows)]
            ShellError::SecretFdWindows => "--secret-fd is Unix-only; use --secret-stdin",
            ShellError::ArgvSecret => {
                "secrets on the command line are refused; use --secret-stdin, --secret-fd, or --secret-env"
            }
            ShellError::SecretTerminal => {
                "the hidden secret prompt requires a terminal; use --secret-stdin, --secret-fd, or --secret-env"
            }
            ShellError::SecretTooLong => {
                "the secret exceeds the 4096-byte limit; it is refused, never truncated"
            }
            ShellError::SecretSourceConflict => {
                "at most one secret source may be given; use only one of the prompt, --secret-stdin, --secret-fd, or --secret-env"
            }
            ShellError::Timeout => {
                "the operation timed out after send; its outcome is unknown and it may still be running"
            }
            ShellError::OutcomeUnknown => {
                "the outcome is unknown: the reply was lost; the request is not resent"
            }
            ShellError::OutcomeUnknownWithCode(_) => {
                "the server replied with a refusal whose effects may be partial; do not resend the request"
            }
            ShellError::Interrupted => "interrupted",
            ShellError::RootMutation => {
                "the root resource cannot be modified from the shell; address a database, store, table or function"
            }
            ShellError::ConfirmationRequired => {
                "this command changes state or cancels work; confirm interactively or pass --yes in batch mode"
            }
            ShellError::InvalidMode => {
                "MODE must be an octal mode (1 to 4 digits, 0-7 only, at most 7777)"
            }
            ShellError::UnknownPrincipal => {
                "the named owner or group does not exist on this server"
            }
            ShellError::StoredNameMismatch => {
                "the user-drop confirmation did not match the exact stored spelling; nothing was dropped"
            }
            ShellError::InvalidOwner => {
                "the addressed owner or group does not exist on this server"
            }
            ShellError::HmacMismatch => {
                "the signed request was refused by the server: its signature did not match"
            }
            ShellError::HmacRequired => {
                "the request carried no signature the server accepts for a destructive change"
            }
            ShellError::UnknownDb => {
                "the addressed resource does not exist on this server"
            }
            ShellError::TreeTooLarge => {
                "the access tree exceeds the shell's 2000-node projection limit; narrow the databases with group tree --db DATABASE (functions are never filtered)"
            }
            ShellError::ReadOnlyReplica => {
                "this node is a read-only replica and refuses writes; repeat the change on the leader"
            }
            ShellError::Cancelled => {
                "the request was cancelled before it finished; its earlier effects may already be applied"
            }
            ShellError::NestingTooDeep => {
                "the request is nested past a server limit; simplify it"
            }
            ShellError::BackupAlreadyRunning => {
                "another online copy is already running on this node; wait for it to finish or cancel the current run"
            }
            ShellError::BackupInvalidDestination => {
                "the server refused the backup destination; give an absolute path on the server outside its data directory"
            }
            ShellError::BackupUnavailable => "this node has no online-copy facility configured",
            ShellError::OnlineBackupFollowerReadOnly => {
                "this node is a read-only replica: starting or cancelling an online copy is refused here; run it on the leader"
            }
            ShellError::SchemaMigrationFollowerReadOnly => {
                "this node is a read-only replica and has no consistent migration-journal view; ask the leader"
            }
            ShellError::SchemaMigrationInProgress => {
                "a schema migration is in progress on this database; wait for it to finish"
            }
            ShellError::SchemaMigrationInDoubt => {
                "a schema migration is unresolved; read schema-migration status and recover it"
            }
            ShellError::SchemaMigrationChecksumMismatch => {
                "a migration body differs from the one recorded in the journal"
            }
            ShellError::SchemaMigrationGap => {
                "the migration ordinals do not continue the journal"
            }
            ShellError::SchemaMigrationPredecessorMismatch => {
                "the expected predecessor is not the journal head; read schema-migration status"
            }
            ShellError::SchemaMigrationDurabilityUnavailable => {
                "the migration journal could not be read or made durable on the server"
            }
            ShellError::SchemaMigrationPostconditionFailed => {
                "a migration operation failed its postcondition; the journal stays unresolved"
            }
            ShellError::SchemaMigrationIdentityMismatch => {
                "the request targets a different database identity than the serving database"
            }
            ShellError::SchemaMigrationOperationDeferred => {
                "the server defers this migration operation"
            }
            ShellError::BackupIo => "the online copy failed on an I/O error on the server node; its own message text is never reproduced",
            ShellError::ExportSessionOnly => "an export job belongs to the session that started it",
            ShellError::ExportBusy => "an online export job is already running on this server; wait for it to finish or cancel it",
            ShellError::ExportUnavailable => "online export is not configured or unavailable on this node",
            ShellError::ExportNotFound => "no online export job is visible to this session",
        }
    }

    /// Whether the same command may succeed if repeated. A code of the wire
    /// is answered by the SDK's table; `false` wherever the outcome of a
    /// write is unknown.
    pub(in crate::shell) fn retryable(self) -> bool {
        match self {
            // Nothing was sent, or it was refused before it ran.
            ShellError::Connection | ShellError::RateLimited => true,
            ShellError::LoginRefused { retryable }
            | ShellError::TransactionAborted { retryable } => retryable,
            other => WireFaultCode::from_label(other.code()).is_some_and(fault_is_retryable),
        }
    }

    /// Exit code, exactly the design §5 table; no failure maps to 0.
    pub(in crate::shell) fn exit(self) -> u8 {
        match self {
            ShellError::Usage
            | ShellError::OutputVersion
            | ShellError::MissingTty
            | ShellError::InvalidRecordId
            | ShellError::InvalidMode
            | ShellError::InvalidDocument
            | ShellError::DocumentRequired
            | ShellError::InteractiveOnly
            | ShellError::TransactionState => 1,
            ShellError::ExportSessionOnly => 1,
            ShellError::Connection | ShellError::ConnectionLost => 2,
            ShellError::Authentication
            | ShellError::ChallengeLayout
            | ShellError::PrimaryLoginRequired
            | ShellError::LoginRefused { .. } => 3,
            ShellError::Denied => 4,
            ShellError::Server
            | ShellError::Fault(_)
            | ShellError::RateLimited
            | ShellError::ProjectionLimit
            | ShellError::NotFound
            | ShellError::UnknownTable
            | ShellError::ResyncRequired
            | ShellError::ResultTooLarge
            | ShellError::UnknownPrincipal
            | ShellError::InvalidOwner
            | ShellError::HmacMismatch
            | ShellError::HmacRequired
            | ShellError::UnknownDb
            | ShellError::TreeTooLarge
            | ShellError::ReadOnlyReplica
            | ShellError::Cancelled
            | ShellError::NestingTooDeep
            | ShellError::BackupAlreadyRunning
            | ShellError::BackupInvalidDestination
            | ShellError::BackupUnavailable
            | ShellError::OnlineBackupFollowerReadOnly
            | ShellError::SchemaMigrationFollowerReadOnly
            | ShellError::SchemaMigrationInProgress
            | ShellError::SchemaMigrationInDoubt
            | ShellError::SchemaMigrationChecksumMismatch
            | ShellError::SchemaMigrationGap
            | ShellError::SchemaMigrationPredecessorMismatch
            | ShellError::SchemaMigrationDurabilityUnavailable
            | ShellError::SchemaMigrationPostconditionFailed
            | ShellError::SchemaMigrationIdentityMismatch
            | ShellError::SchemaMigrationOperationDeferred
            | ShellError::BackupIo
            | ShellError::ExportBusy
            | ShellError::ExportUnavailable
            | ShellError::ExportNotFound
            | ShellError::TransactionAborted { .. }
            | ShellError::TransactionRollbackOnly => 5,
            ShellError::Unsupported
            | ShellError::Plaintext
            | ShellError::Deferred
            | ShellError::Resume
            | ShellError::MissingPin
            | ShellError::PinMismatch
            | ShellError::InvalidProfile
            | ShellError::InsecureProfile
            | ShellError::InvalidSecret
            | ShellError::InsecureSecret
            | ShellError::ArgvSecret
            | ShellError::SecretTerminal
            | ShellError::SecretTooLong
            | ShellError::SecretSourceConflict
            | ShellError::RootMutation
            | ShellError::ConfirmationRequired
            | ShellError::StoredNameMismatch
            | ShellError::ObsoleteProfileField(_)
            | ShellError::InvalidCredential
            | ShellError::KeyFileExposed
            | ShellError::KeySourceRequired
            | ShellError::ActiveKeysRequired
            | ShellError::PasswordSource
            | ShellError::PasswordMismatch
            | ShellError::PasswordPolicy
            | ShellError::OutputFile => 6,
            #[cfg(windows)]
            ShellError::SecretFdWindows => 6,
            ShellError::Timeout
            | ShellError::HeadWallTime
            | ShellError::OutcomeUnknown
            | ShellError::OutcomeUnknownWithCode(_)
            | ShellError::WriteLost => 7,
            ShellError::Interrupted => 130,
        }
    }
}
