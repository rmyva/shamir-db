//! Errors of the durable audit appender: of opening its history and of writing.

use shamir_connect::server::audit_chain::{AuditError, MAX_RECORD_BYTES};
use std::io;
use std::path::PathBuf;

/// Fail-closed errors from opening and verifying a durable audit history.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum AuditRecoveryError {
    /// Filesystem operation failed.
    #[error("audit I/O at {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    /// Appender checkpoint database operation failed.
    #[error("audit checkpoint store at {path}: {source}")]
    CheckpointStore {
        path: PathBuf,
        #[source]
        source: AppenderError,
    },
    /// The Fjall checkpoint row has the wrong size.
    #[error("malformed audit checkpoint at {path}: expected 40 bytes, got {length}")]
    MalformedCheckpoint { path: PathBuf, length: usize },
    /// A checkpoint is not a valid chain position (zero or invalid genesis).
    #[error("invalid audit checkpoint at next sequence {next_seq}")]
    InvalidAnchor { next_seq: u64 },
    /// The two trusted stores disagree at the same chain position.
    #[error("audit checkpoints conflict at next sequence {next_seq}")]
    ConflictingAnchors { next_seq: u64 },
    /// A checkpoint disagrees with the authenticated history at its position.
    #[error("audit checkpoint digest mismatch at next sequence {next_seq}")]
    AnchorMismatch { next_seq: u64 },
    /// A trusted checkpoint lies beyond the verified tail.
    #[error("audit log truncation: checkpoint {next_seq} is past verified next sequence {verified_next_seq}")]
    AnchorPastTail {
        next_seq: u64,
        verified_next_seq: u64,
    },
    /// Retention removed genesis and neither anchor authenticates the suffix.
    #[error("retained audit history starts at {first_seq} without a usable checkpoint")]
    UnanchoredSuffix { first_seq: u64 },
    /// An audit log path is not a regular file (symlinks are not accepted).
    #[error("audit log is not a regular file: {path}")]
    NotRegularFile { path: PathBuf },
    /// A name in the reserved audit.log.* namespace is not a rotation name.
    #[error("invalid rotated audit log filename: {path}")]
    InvalidRotationName { path: PathBuf },
    /// A record exceeds the startup memory budget.
    #[error("audit record at {path}:{offset} exceeds {} bytes", MAX_RECORD_BYTES)]
    RecordTooLarge { path: PathBuf, offset: u64 },
    /// A rotated file has an unterminated final record.
    #[error("unterminated rotated audit record at {path}:{offset}")]
    ArchivedFragment { path: PathBuf, offset: u64 },
    /// An active record parses but lacks its final LF; recovery does not discard it.
    #[error("parseable active audit record lacks LF at {path}:{offset}")]
    UnterminatedActiveRecord { path: PathBuf, offset: u64 },
    /// A newline-terminated record cannot be decoded.
    #[error("malformed audit record at {path}:{offset}: {source}")]
    MalformedRecord {
        path: PathBuf,
        offset: u64,
        #[source]
        source: AppenderError,
    },
    /// A record's canonical representation is invalid.
    #[error("invalid canonical audit record at {path}:{offset}: {source}")]
    InvalidCanonicalRecord {
        path: PathBuf,
        offset: u64,
        #[source]
        source: AuditError,
    },
    /// A record is missing, duplicated or out of order.
    #[error("audit sequence gap at {path}:{offset}: expected {expected}, found {found}")]
    SequenceGap {
        path: PathBuf,
        offset: u64,
        expected: u64,
        found: u64,
    },
    /// A record does not point to its verified predecessor.
    #[error("audit chain link mismatch at {path}:{offset}")]
    LinkMismatch { path: PathBuf, offset: u64 },
    /// A record's HMAC does not verify.
    #[error("audit HMAC mismatch at {path}:{offset}")]
    HmacMismatch { path: PathBuf, offset: u64 },
    /// The recovered position leaves no sequence available for the writer.
    #[error("audit sequence exhausted at {path}:{offset}")]
    SequenceExhausted { path: PathBuf, offset: u64 },
}

/// Errors raised by [`FjallAuditAppender`] open + flush operations.
#[derive(Debug, thiserror::Error)]
pub enum AppenderError {
    /// Underlying I/O failure (file open, write, fsync).
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    /// fjall error while opening / committing the checkpoint keyspace.
    #[error("fjall: {0}")]
    Fjall(#[from] fjall::Error),
    /// A checkpoint row has the wrong byte length.
    #[error("malformed audit checkpoint row: expected 40 bytes, got {length}")]
    MalformedCheckpoint {
        /// Actual stored row length in bytes.
        length: usize,
    },
    /// A checkpoint tuple is not a valid chain position (zero next sequence
    /// or a genesis position carrying a non-genesis digest).
    #[error("invalid audit checkpoint at next sequence {next_seq}")]
    InvalidAnchor {
        /// Attempted next sequence of the refused tuple.
        next_seq: u64,
    },
    /// A checkpoint at an older chain position than the persisted anchor
    /// row was attempted (fail-closed anchor regression refusal).
    #[error(
        "audit anchor regression: persisted next sequence {persisted} is past attempted {attempted}"
    )]
    AnchorRegression { persisted: u64, attempted: u64 },
    /// A checkpoint at the same persisted position carries a
    /// different digest (fail-closed same-position conflict refusal).
    #[error("audit anchor conflict at next sequence {next_seq}")]
    AnchorConflict { next_seq: u64 },
}
