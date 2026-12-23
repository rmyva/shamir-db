//! Wire algorithm identifier for authentication keys.

use serde::{Deserialize, Serialize};

/// The signature algorithm of an authentication key. Only Ed25519 is
/// supported today; the enum exists so the wire form stays an explicit
/// tagged value rather than an implicit assumption.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AuthKeyAlgorithm {
    /// Ed25519 public-key signatures.
    Ed25519,
}
