//! Session handle, identity, nonce and generation newtypes.
//!
//! Secrets are redacted in `Debug` output and all-zero values are rejected
//! when generated from OS entropy.

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;

use crate::common::crypto::{sha256, try_random_array};
use crate::common::domain_tags::SESSION_HANDLE_DIGEST_V1;
use crate::common::error::{Error, Result};

/// Length of an opaque session handle in bytes.
pub const SESSION_HANDLE_BYTES: usize = 32;

/// Length of an internal session identity in bytes.
pub const SESSION_IDENTITY_BYTES: usize = 32;

/// Length of a session generation nonce in bytes.
pub const GENERATION_NONCE_BYTES: usize = 32;

/// Length of a connection nonce in bytes.
pub const CONNECTION_NONCE_BYTES: usize = 32;

/// Wire-string prefix for an opaque session handle.
pub const HANDLE_WIRE_PREFIX: &str = "ss1.";

/// Opaque 32-byte session handle (bearer secret, redacted in `Debug`).
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct SessionHandle([u8; SESSION_HANDLE_BYTES]);

impl core::fmt::Debug for SessionHandle {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("SessionHandle(<REDACTED:32>)")
    }
}

impl SessionHandle {
    /// Wrap existing handle bytes.
    pub const fn from_bytes(bytes: [u8; SESSION_HANDLE_BYTES]) -> Self {
        Self(bytes)
    }

    /// Raw handle bytes.
    pub const fn as_bytes(&self) -> &[u8; SESSION_HANDLE_BYTES] {
        &self.0
    }

    /// Generate a fresh non-zero handle from OS entropy.
    ///
    /// An all-zero draw is rerolled once; a second all-zero draw fails.
    pub fn try_generate() -> Result<Self> {
        for _ in 0..2 {
            let bytes = try_random_array::<SESSION_HANDLE_BYTES>()?;
            if bytes.iter().any(|&b| b != 0) {
                return Ok(Self(bytes));
            }
        }
        Err(Error::InvalidInput("all-zero session handle"))
    }

    /// Domain-separated digest of this handle.
    pub fn digest(&self) -> HandleDigest {
        let mut input = Vec::with_capacity(SESSION_HANDLE_DIGEST_V1.len() + SESSION_HANDLE_BYTES);
        input.extend_from_slice(SESSION_HANDLE_DIGEST_V1);
        input.extend_from_slice(&self.0);
        HandleDigest(sha256(&input))
    }

    /// Canonical wire string (`ss1.` + unpadded URL-safe base64).
    pub fn to_wire_string(&self) -> String {
        let mut out = String::with_capacity(HANDLE_WIRE_PREFIX.len() + 43);
        out.push_str(HANDLE_WIRE_PREFIX);
        out.push_str(&URL_SAFE_NO_PAD.encode(self.0));
        out
    }

    /// Parse the canonical `ss1.` wire string.
    ///
    /// Rejects wrong prefixes, padding, whitespace, wrong lengths, and
    /// non-canonical base64 trailing bits.
    pub fn parse_wire(input: &str) -> Result<Self> {
        let invalid = || Error::InvalidInput("invalid session handle");
        let encoded = input.strip_prefix(HANDLE_WIRE_PREFIX).ok_or_else(invalid)?;
        let decoded = URL_SAFE_NO_PAD.decode(encoded).map_err(|_| invalid())?;
        if decoded.len() != SESSION_HANDLE_BYTES {
            return Err(invalid());
        }
        if URL_SAFE_NO_PAD.encode(&decoded) != encoded {
            return Err(invalid());
        }
        let mut bytes = [0u8; SESSION_HANDLE_BYTES];
        bytes.copy_from_slice(&decoded);
        Ok(Self(bytes))
    }
}

/// Domain-separated digest of a [`SessionHandle`] (redacted in `Debug`).
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct HandleDigest([u8; 32]);

impl core::fmt::Debug for HandleDigest {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("HandleDigest(<REDACTED:32>)")
    }
}

impl HandleDigest {
    /// Wrap digest bytes.
    pub const fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    /// Raw digest bytes.
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

/// Internal session identity (server-side secret, redacted in `Debug`).
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct SessionIdentity([u8; SESSION_IDENTITY_BYTES]);

impl core::fmt::Debug for SessionIdentity {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("SessionIdentity(<REDACTED:32>)")
    }
}

impl SessionIdentity {
    /// Wrap existing identity bytes.
    pub const fn from_bytes(bytes: [u8; SESSION_IDENTITY_BYTES]) -> Self {
        Self(bytes)
    }

    /// Raw identity bytes.
    pub const fn as_bytes(&self) -> &[u8; SESSION_IDENTITY_BYTES] {
        &self.0
    }

    /// Generate a fresh non-zero identity from OS entropy.
    ///
    /// An all-zero draw is rerolled once; a second all-zero draw fails.
    pub fn try_generate() -> Result<Self> {
        for _ in 0..2 {
            let bytes = try_random_array::<SESSION_IDENTITY_BYTES>()?;
            if bytes.iter().any(|&b| b != 0) {
                return Ok(Self(bytes));
            }
        }
        Err(Error::InvalidInput("all-zero session identity"))
    }
}

/// Monotonic session generation number.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Generation(u64);

impl Generation {
    /// Initial generation for a freshly created session.
    pub const INITIAL: Generation = Generation(1);

    /// Wrap a raw generation value.
    pub const fn from_u64(value: u64) -> Self {
        Self(value)
    }

    /// Raw generation value.
    pub const fn as_u64(self) -> u64 {
        self.0
    }

    /// Next generation, or `None` on `u64::MAX` overflow.
    pub fn next(self) -> Option<Self> {
        self.0.checked_add(1).map(Self)
    }
}

/// Non-zero generation nonce (redacted in `Debug`).
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct GenerationNonce([u8; GENERATION_NONCE_BYTES]);

impl core::fmt::Debug for GenerationNonce {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("GenerationNonce(<REDACTED:32>)")
    }
}

impl GenerationNonce {
    /// Wrap existing nonce bytes.
    pub const fn from_bytes(bytes: [u8; GENERATION_NONCE_BYTES]) -> Self {
        Self(bytes)
    }

    /// Raw nonce bytes.
    pub const fn as_bytes(&self) -> &[u8; GENERATION_NONCE_BYTES] {
        &self.0
    }

    /// Generate a fresh non-zero nonce from OS entropy.
    ///
    /// An all-zero draw is rerolled once; a second all-zero draw fails.
    pub fn try_generate() -> Result<Self> {
        for _ in 0..2 {
            let bytes = try_random_array::<GENERATION_NONCE_BYTES>()?;
            if bytes.iter().any(|&b| b != 0) {
                return Ok(Self(bytes));
            }
        }
        Err(Error::InvalidInput("all-zero generation nonce"))
    }
}

/// Non-zero connection nonce (redacted in `Debug`).
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct ConnectionNonce([u8; CONNECTION_NONCE_BYTES]);

impl core::fmt::Debug for ConnectionNonce {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("ConnectionNonce(<REDACTED:32>)")
    }
}

impl ConnectionNonce {
    /// Wrap existing nonce bytes.
    pub const fn from_bytes(bytes: [u8; CONNECTION_NONCE_BYTES]) -> Self {
        Self(bytes)
    }

    /// Raw nonce bytes.
    pub const fn as_bytes(&self) -> &[u8; CONNECTION_NONCE_BYTES] {
        &self.0
    }

    /// Generate a fresh non-zero nonce from OS entropy.
    ///
    /// An all-zero draw is rerolled once; a second all-zero draw fails.
    pub fn try_generate() -> Result<Self> {
        for _ in 0..2 {
            let bytes = try_random_array::<CONNECTION_NONCE_BYTES>()?;
            if bytes.iter().any(|&b| b != 0) {
                return Ok(Self(bytes));
            }
        }
        Err(Error::InvalidInput("all-zero connection nonce"))
    }
}
