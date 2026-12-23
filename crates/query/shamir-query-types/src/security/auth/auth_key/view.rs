//! Read-only projection of one stored authentication key.

use serde::{Deserialize, Serialize};

use super::algorithm::AuthKeyAlgorithm;

/// A stored authentication key as returned by the key-admin listing and
/// enrollment-completion replies. Public material only: no private key
/// bytes ever appear here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthKeyView {
    /// The key's server-assigned identifier.
    pub kid: String,
    /// The key's signature algorithm.
    pub algorithm: AuthKeyAlgorithm,
    /// The raw public-key bytes (msgpack `bin` on the wire).
    #[serde(with = "serde_bytes")]
    pub public_key: Vec<u8>,
    /// A stable human-comparable digest of the public key.
    pub fingerprint: String,
    /// Optional caller-supplied label (empty when unset).
    pub label: String,
    /// Enrollment completion time, nanoseconds since the Unix epoch.
    pub created_at_ns: u64,
    /// Revocation time, if the key has been revoked.
    pub revoked_at_ns: Option<u64>,
    /// The credential version the key is bound to.
    pub credential_version: u64,
}
