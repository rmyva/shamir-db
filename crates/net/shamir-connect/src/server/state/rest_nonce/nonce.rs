//! One-use REST nonce newtype and its issued-nonce record.

use std::sync::atomic::AtomicBool;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;

use crate::common::crypto::try_random_array;
use crate::common::error::{Error, Result};
use crate::common::handle::HandleDigest;

use super::layout::REST_NONCE_BYTES;

/// Non-zero one-use REST request nonce (redacted in `Debug`).
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct RestNonce([u8; REST_NONCE_BYTES]);

impl core::fmt::Debug for RestNonce {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("RestNonce(<REDACTED:32>)")
    }
}

impl RestNonce {
    /// Wrap existing nonce bytes.
    pub const fn from_bytes(bytes: [u8; REST_NONCE_BYTES]) -> Self {
        Self(bytes)
    }

    /// Raw nonce bytes.
    pub const fn as_bytes(&self) -> &[u8; REST_NONCE_BYTES] {
        &self.0
    }

    /// Generate a fresh non-zero nonce from OS entropy.
    ///
    /// An all-zero draw is rerolled once; a second all-zero draw fails.
    pub fn try_generate() -> Result<Self> {
        for _ in 0..2 {
            let bytes = try_random_array::<REST_NONCE_BYTES>()?;
            if bytes.iter().any(|&b| b != 0) {
                return Ok(Self(bytes));
            }
        }
        Err(Error::InvalidInput("all-zero rest nonce"))
    }

    /// Wire string (unpadded URL-safe base64, no prefix).
    pub fn to_wire_string(&self) -> String {
        URL_SAFE_NO_PAD.encode(self.0)
    }

    /// Parse a wire string.
    ///
    /// Rejects padding, whitespace, wrong decoded lengths, and non-canonical
    /// base64 trailing bits.
    pub fn parse_wire(input: &str) -> Result<Self> {
        let invalid = || Error::InvalidInput("invalid rest nonce");
        if input.is_empty() {
            return Err(invalid());
        }
        let decoded = URL_SAFE_NO_PAD.decode(input).map_err(|_| invalid())?;
        if decoded.len() != REST_NONCE_BYTES {
            return Err(invalid());
        }
        if URL_SAFE_NO_PAD.encode(&decoded) != input {
            return Err(invalid());
        }
        let mut bytes = [0u8; REST_NONCE_BYTES];
        bytes.copy_from_slice(&decoded);
        Ok(Self(bytes))
    }
}

/// Server-side record bound to an issued REST nonce.
pub(super) struct RestNonceRecord {
    /// Digest of the session handle the nonce was issued for.
    pub(super) handle_digest: HandleDigest,
    /// Session generation at issue time.
    pub(super) generation: u64,
    /// Generation nonce at issue time.
    pub(super) generation_nonce: [u8; 32],
    /// Audience the nonce was issued for.
    pub(super) audience: String,
    /// Expiry timestamp in nanoseconds.
    pub(super) expires_at_ns: u64,
    /// Set while one request is using the nonce.
    pub(super) claimed: AtomicBool,
}
