//! Session family store errors.

use thiserror::Error;

/// In-memory session-family store failures.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum FamilyError {
    /// Per-user family cap reached.
    #[error("family limit per user reached")]
    UserLimitReached,
    /// Per-node family cap reached.
    #[error("family limit per node reached")]
    NodeLimitReached,
    /// Session family already exists.
    #[error("session family already exists")]
    Duplicate,
    /// Unknown session handle.
    #[error("unknown session handle")]
    UnknownHandle,
    /// Stale session generation.
    #[error("stale session generation")]
    StaleGeneration,
    /// Session expired.
    #[error("session expired")]
    Expired,
    /// Session revoked.
    #[error("session revoked")]
    Revoked,
    /// Session admission limit reached.
    #[error("session admission limit reached")]
    AdmissionLimitReached,
    /// Session proof rejected.
    #[error("session proof rejected")]
    ProofRejected,
    /// Session rotation conflict.
    #[error("session rotation conflict")]
    RotationConflict,
    /// Session entropy unavailable.
    #[error("session entropy unavailable")]
    Entropy,
}
