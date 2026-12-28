use thiserror::Error;

use super::rejected_fault::{RejectedFault, Summary};
use shamir_types::codecs::CodecError;
use shamir_types::core::interner::{InternerError, InternerQuotaKind};

/// A generic error type for all database and storage operations.
#[derive(Error, Debug)]
pub enum DbError {
    /// The requested item was not found.
    #[error("Item not found: {0}")]
    NotFound(String),

    /// The key already exists and cannot be inserted again.
    #[error("Key already exists: {0}")]
    KeyExists(String),

    /// Duplicate value for unique index.
    #[error("Duplicate key: {0}")]
    DuplicateKey(String),

    /// Cannot create unique index due to duplicate values.
    /// Contains: (index_name, duplicate_count, sample_value)
    #[error(
        "Cannot create unique index '{0}': found {1} records with duplicate values (example: {2})"
    )]
    UniqueIndexCreationFailed(String, usize, String),

    /// An open-time index/identity rebuild of a specific table failed. The
    /// `table` field carries the failing table's own identity, so callers
    /// classify per-table damage structurally instead of matching message
    /// text; the original error is preserved as `source`.
    #[error("index rebuild failed for table '{table}': {source}")]
    IndexRebuildFailed { table: String, source: Box<DbError> },

    /// An error originating from the underlying storage backend.
    #[error("Storage backend error: {0}")]
    Storage(String),

    /// The journal entry of one transaction is longer than a journal frame may
    /// be. Refused before anything is queued: nothing was written.
    #[error(
        "transaction too large: {bytes} bytes, the limit is {limit}; \
         nothing was written, split it into smaller ones"
    )]
    TransactionTooLarge { bytes: usize, limit: usize },

    /// A WAL-less apply failed or was interrupted; new writes require reopen.
    #[error("Repository requires reopen: {0}")]
    RepoRequiresReopen(String),

    // VIS-4a: exceptional STRICT acknowledgement, not a retryable write failure.
    #[error(
        "Write committed at {commit_version}, visible through {visible_through}: {reason}; do not retry"
    )]
    WriteCommittedVisibilityPending {
        commit_version: u64,
        visible_through: u64,
        reason: &'static str,
    },

    /// An error related to configuration.
    #[error("Configuration error: {0}")]
    Config(String),

    /// An error during serialization or deserialization.
    #[error("Codec error: {0}")]
    Codec(String),

    /// A generic I/O error.
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),

    /// An internal logic error.
    #[error("Internal error: {0}")]
    Internal(String),

    /// A validation error (e.g., schema validation).
    #[error("Validation error: {0}")]
    Validation(String),

    /// The requested snapshot version has not been allocated yet.
    #[error("AsOf version {requested} exceeds allocation high-water mark {allocated}")]
    AsOfFutureVersion { requested: u64, allocated: u64 },

    /// An indeterminate WAL outcome prevents the snapshot from settling.
    #[error("AsOf version {requested} cannot become visible; reopen the repository")]
    AsOfReopenRequired { requested: u64 },

    /// Versions a read at this point needs have been removed.
    #[error("AsOf version {requested} is below the history floor {floor}")]
    AsOfBelowHistoryFloor { requested: u64, floor: u64 },

    // VIS-2 read-only observation errors (separate from follower durability).
    #[error("Visibility version {requested} exceeds allocation high-water mark {allocated}")]
    VisibilityFutureVersion { requested: u64, allocated: u64 },

    #[error("Invalid visibility wait: {reason}")]
    VisibilityWaitInvalid { reason: String },

    #[error("AsOf version {requested} timed out at visible prefix {visible_through}")]
    AsOfVisibilityTimeout {
        requested: u64,
        visible_through: u64,
        blocking_version: u64,
    },

    /// An error from the function engine (compile, invoke, registry).
    #[error("Function error: {0}")]
    Function(String),

    /// One or more validators rejected the write with structured,
    /// field-bound faults (S3).
    #[error("Validator rejected: {}", Summary(.0))]
    ValidatorRejected(Vec<RejectedFault>),

    /// A validator could not be invoked (missing from registry, WASM
    /// trap, undecodable return). Fail-closed: operator/deploy fault.
    #[error("Validator invalid: {0}")]
    ValidatorInvalid(String),

    /// No capacity to run a validator right now; the write was not made and
    /// may be retried. Wire code `server_busy`.
    #[error("server busy: {0}")]
    ServerBusy(String),

    /// An implicit SET lookup found a committed target row that is absent from
    /// the transaction snapshot. The engine may retry this narrowly-scoped
    /// stale-snapshot upsert race from a fresh implicit transaction.
    #[error("implicit SET target row is outside the transaction snapshot")]
    ImplicitSetSnapshotRace,

    /// A transactional conflict aborted the operation. Carries a
    /// human-readable description of the conflict (e.g. wound-wait abort,
    /// lock contention that could not be resolved). The engine maps this
    /// to a `"tx_conflict"`-style wire reason where appropriate.
    #[error("Conflict: {0}")]
    Conflict(String),

    /// Optimistic-concurrency (CAS) mismatch on `UpdateOp`/`DeleteOp::
    /// expected_version`. The detail string names the offending table/key
    /// plus the expected and actual versions. Engine wire-mapping surfaces
    /// this as `BatchError::QueryError { code: Some("version_conflict") }`
    /// (and `DbResponse::Error { code: "version_conflict" }`); TS callers
    /// branch on `ShamirDbError.code === "version_conflict"`.
    #[error("Version conflict: {0}")]
    VersionConflict(String),

    /// The source table of a `RENAME TABLE` is temporarily frozen for writes
    /// while the rename is in flight.
    #[error("table '{table}' is frozen for rename")]
    RenameFrozen { table: String },

    /// An index is currently being dropped and is in its reader-drain window.
    /// The lookup result is deliberately withheld. Callers should retry or
    /// re-plan without this index.
    #[error(
        "Index '{0}' is currently being dropped; lookup result unavailable — retry or re-plan"
    )]
    IndexDrainInProgress(String),

    /// A repository-wide atomic batch (`Repo::begin_atomic_batch`) is not
    /// supported by this backend.
    #[error("Repository-wide atomic batch is not supported by this backend: {0}")]
    AtomicBatchUnsupported(String),

    /// S5c-X PR8b: an ordinary read hit a replication destination that is in
    /// `resync_required` quarantine (identity/epoch fence tripped or terminal
    /// journal gap). The destination's local state is stale/diverged; reads are
    /// refused until a replacement seed is installed and the quarantine cleared.
    ///
    /// Boxed: three inline `String`s made this the largest variant and grew
    /// every `DbResult` on every path (nested-batch stack overflow in CI).
    #[error(
        "repository {}/{} is quarantined (resync_required): {}",
        .0.db,
        .0.repo,
        .0.reason
    )]
    ResyncRequired(Box<ResyncRequiredInfo>),

    /// Durable follower state this version refuses (S5c-X PR6b-3). No in-place
    /// migration exists; the operator reseeds the affected subscription.
    #[error(
        "follower repository state refused ({reason:?}); no migration exists — reseed required"
    )]
    FollowerStateRefused { reason: FollowerRefusalReason },
    /// S5c-X PR8b-2: a `system/subscriptions` catalogue row is missing
    /// required fields or carries an invalid/unsupported durable binding.
    /// Open fails with this typed error (the operator replaces/reseeds the
    /// row); at runtime the last safe quarantine snapshot is retained.
    ///
    /// Boxed: two inline `String`s, same ratchet as [`DbError::ResyncRequired`].
    #[error("subscription catalogue row '{}' is invalid: {}", .0.subscription, .0.reason)]
    SubscriptionCatalogue(Box<SubscriptionCatalogueError>),

    /// S5c-X PR8b-2 round 5 (B4): a destination lifecycle op (DROP/RENAME of
    /// a database or repo, DROP DATABASE … CASCADE) hit a destination that is
    /// referenced by a durable subscription binding — including a destination
    /// whose quarantine key was only PREPUBLISHED in the quarantine cache —
    /// or named by a publication or replication profile.
    /// The detail names the operation, the target and EVERY blocking
    /// subscription (with its binding generation), publication and profile.
    #[error("{detail}")]
    ReplicationDestinationBound { detail: String },

    /// S5c-X PR8b-2 round 5 (B4): DROP SUBSCRIPTION of a quarantined
    /// subscription (durably marked or prepublished in the quarantine cache)
    /// is refused: dropping is not evidence of consistency, and in-place
    /// abandonment is not supported in this version. Distinct from the
    /// read-path `resync_required`.
    #[error("{detail}")]
    ReplicationDestinationQuarantined { detail: String },

    /// RU8 (P1-FIX-PLAN G10): a metered interner touch exceeded the per-repo
    /// admission quota. Non-retryable; the operator raises per-repo `SHAMIR_INTERNER_MAX_NAMES` / `SHAMIR_INTERNER_MAX_NAME_BYTES`
    /// or the process-wide `SHAMIR_INTERNER_PROCESS_MAX_NAMES` / `SHAMIR_INTERNER_PROCESS_MAX_NAME_BYTES`.
    /// Wire code: `interner_quota_exceeded` (via [`DbError::code`]).
    #[error("interner quota exceeded for repo {repo}: {kind:?} limit {limit} — raise SHAMIR_INTERNER_MAX_NAMES / SHAMIR_INTERNER_MAX_NAME_BYTES (per repository) or SHAMIR_INTERNER_PROCESS_MAX_NAMES / SHAMIR_INTERNER_PROCESS_MAX_NAME_BYTES (process-wide)")]
    InternerQuotaExceeded {
        repo: String,
        kind: InternerQuotaKind,
        limit: u64,
    },

    /// R1c: a schema-migration journal row is corrupt — either UNROUTABLE
    /// (undecodable physical row, missing/malformed routing key, or a key
    /// whose identity contradicts the row's routing identity) or ROUTED but
    /// failing its semantic validation (envelope mismatch, unreadable or
    /// non-admitted event payload, drifted/duplicated control or history).
    /// The whole journal fails closed — no database can be quarantined —
    /// until the row is repaired. Storage/read failures (`Locked`, backend
    /// errors) are NEVER this variant. Wire code:
    /// `schema_migration_durability_unavailable` (via [`DbError::code`]).
    /// The Display carries the stable code so string-wrapped startup
    /// diagnostics (e.g. the server launcher's `BootError::ShamirDbInit`)
    /// still surface it to operators.
    #[error("[schema_migration_durability_unavailable] schema migration journal unreadable: {0}")]
    SchemaMigrationJournalUnreadable(String),

    /// A record is nested past its decode bound. Wire code `nesting_too_deep`.
    #[error("record nesting exceeds the nesting limit {limit}")]
    NestingTooDeep { limit: u64 },
}

/// Heap payload of [`DbError::SubscriptionCatalogue`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubscriptionCatalogueError {
    pub subscription: String,
    pub reason: String,
}

/// Heap payload of [`DbError::ResyncRequired`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResyncRequiredInfo {
    pub db: String,
    pub repo: String,
    pub reason: String,
}

/// Why durable follower state was refused. The receipt protocol is the only
/// follower apply protocol; unsupported states are refused, never migrated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FollowerRefusalReason {
    /// A legacy fixed-width/u64, v1 or v2 bookmark record is present.
    LegacyBookmarkFormat,
    /// The bookmark record is malformed, truncated, or of an unknown version.
    MalformedBookmark,
    /// A nonzero allocation floor (or other pre-receipt installation state)
    /// exists without a v3 bookmark record; reseeding is required.
    LegacyFollowerState,
}

// Ratchet: a new inline-heavy variant must be boxed, not widen every `DbResult`.
const _: () = assert!(std::mem::size_of::<DbError>() <= 64);

impl From<CodecError> for DbError {
    fn from(err: CodecError) -> Self {
        match err {
            // Keep the typed quota error (and its wire code) intact through
            // codec call chains; other codec failures stay stringly Codec.
            CodecError::Interner(inner) => inner.into(),
            other => DbError::Codec(other.to_string()),
        }
    }
}

impl From<InternerError> for DbError {
    fn from(err: InternerError) -> Self {
        match err {
            InternerError::QuotaExceeded { label, kind, limit } => DbError::InternerQuotaExceeded {
                repo: label,
                kind,
                limit,
            },
            other => DbError::Codec(other.to_string()),
        }
    }
}

impl DbError {
    pub(crate) fn missing_key(key: &crate::types::RecordKey) -> Self {
        Self::NotFound(format!(
            "record not found (key length: {} bytes)",
            key.len()
        ))
    }

    /// Build [`DbError::ResyncRequired`] for a quarantined `db`/`repo`.
    pub fn resync_required(db: &str, repo: &str, reason: String) -> Self {
        DbError::ResyncRequired(Box::new(ResyncRequiredInfo {
            db: db.to_string(),
            repo: repo.to_string(),
            reason,
        }))
    }

    /// Build [`DbError::SubscriptionCatalogue`] for an invalid subscription
    /// row, naming the subscription and the reason.
    pub fn subscription_catalogue(subscription: &str, reason: impl Into<String>) -> Self {
        DbError::SubscriptionCatalogue(Box::new(SubscriptionCatalogueError {
            subscription: subscription.to_string(),
            reason: reason.into(),
        }))
    }

    /// Return the machine-readable wire code for this error variant, if any.
    /// Used by the engine to populate `BatchError::QueryError.code` (and
    /// `DbResponse::Error.code` on the wire) so clients can branch on typed
    /// codes instead of regex-matching messages.
    pub fn code(&self) -> Option<&'static str> {
        match self {
            DbError::WriteCommittedVisibilityPending { .. } => {
                Some("write_committed_visibility_pending")
            }
            DbError::VisibilityFutureVersion { .. } => Some("visibility_future_version"),
            DbError::VisibilityWaitInvalid { .. } => Some("visibility_wait_invalid"),
            DbError::AsOfVisibilityTimeout { .. } => Some("as_of_visibility_timeout"),
            DbError::RepoRequiresReopen(_) => Some("repo_requires_reopen"),
            DbError::AsOfFutureVersion { .. } => Some("as_of_future_version"),
            DbError::AsOfBelowHistoryFloor { .. } => Some("as_of_below_history_floor"),
            DbError::AsOfReopenRequired { .. } => Some("as_of_reopen_required"),
            DbError::RenameFrozen { .. } => Some("table_rename_in_progress"),
            DbError::Validation(_) => Some("validation"),
            DbError::DuplicateKey(_) => Some("unique_violation"),
            DbError::VersionConflict(_) => Some("version_conflict"),
            DbError::Conflict(_) => Some("tx_conflict"),
            DbError::ServerBusy(_) => Some("server_busy"),
            DbError::IndexDrainInProgress(_) => Some("index_drain_in_progress"),
            DbError::ResyncRequired { .. } => Some("resync_required"),
            DbError::SubscriptionCatalogue(_) => Some("subscription_catalogue_invalid"),
            DbError::ReplicationDestinationBound { .. } => Some("replication_destination_bound"),
            DbError::ReplicationDestinationQuarantined { .. } => {
                Some("replication_destination_quarantined")
            }
            DbError::InternerQuotaExceeded { .. } => Some("interner_quota_exceeded"),
            DbError::SchemaMigrationJournalUnreadable(_) => {
                Some("schema_migration_durability_unavailable")
            }
            DbError::NestingTooDeep { .. } => Some("nesting_too_deep"),
            DbError::TransactionTooLarge { .. } => Some("tx_too_large"),
            _ => None,
        }
    }
}

pub type DbResult<T> = Result<T, DbError>;
