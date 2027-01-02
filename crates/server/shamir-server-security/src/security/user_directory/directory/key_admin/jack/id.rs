//! Key identifiers and indexed lookup results for Jack-key authentication.

use std::sync::Arc;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use sha2::{Digest, Sha256};

/// Return the Jack key identifier: unpadded base64url of SHA-256(public key).
pub fn jack_key_id(public_key: &[u8; 32]) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(public_key))
}

/// Result of an indexed lookup rechecked against authoritative directory state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JackKeyLookup {
    /// No current, usable account key has this identifier.
    Absent,
    /// Exactly one current, usable account key has this identifier.
    One {
        /// Stable account identifier.
        user_id: [u8; 16],
        /// Directory-assigned authentication-key identifier.
        kid: String,
        /// Ed25519 public key.
        public_key: [u8; 32],
        /// Current account credential epoch.
        credential_epoch: u64,
    },
    /// More than one account currently has a key with this identifier.
    Ambiguous {
        /// Stable identifiers of every matching account, in byte order.
        user_ids: Arc<[[u8; 16]]>,
    },
}

/// What the index remembers of a key identifier. It follows each write at once,
/// but it is no proof: ask [`JackKeyLookup`] before anything is done for a key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JackKeyRecall {
    /// No current account key record has this identifier.
    Absent,
    /// Exactly one account has a current key record.
    One {
        /// Ed25519 public key.
        public_key: [u8; 32],
        /// Name of the account.
        user_name: Arc<str>,
        /// Whether the current directory record is active.
        active: bool,
        /// Number of accounts with a retained revocation for this key (zero when active).
        revoked_accounts: usize,
    },
    /// More than one active account has a current key record.
    Ambiguous {
        /// Names of these active accounts.
        user_names: Arc<[Arc<str>]>,
    },
}
