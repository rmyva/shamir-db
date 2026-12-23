//! Fixed-order length-delimited transcript builder.
//!
//! Every transcript starts with a domain-separation tag and appends fields
//! in a deterministic order: length-delimited byte strings carry a `u32`
//! big-endian length prefix, fixed integers are big-endian, and optional
//! fields carry a one-byte presence tag.

use crate::common::crypto::sha256;
use crate::common::types::{BindingMode, TransportKind};

/// Session binding profile embedded into login/activation transcripts.
#[derive(Clone, PartialEq, Eq)]
pub struct SessionBindingProfile {
    /// Listener profile name.
    pub listener_profile: String,
    /// Transport kind.
    pub transport_kind: TransportKind,
    /// Channel binding mode.
    pub binding_mode: BindingMode,
    /// TLS exporter bytes, or all zeros when unavailable.
    pub tls_exporter_or_zeros: [u8; 32],
}

impl SessionBindingProfile {
    /// Build a binding profile.
    pub fn new(
        listener_profile: String,
        transport_kind: TransportKind,
        binding_mode: BindingMode,
        tls_exporter_or_zeros: [u8; 32],
    ) -> Self {
        Self {
            listener_profile,
            transport_kind,
            binding_mode,
            tls_exporter_or_zeros,
        }
    }
}

impl core::fmt::Debug for SessionBindingProfile {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("SessionBindingProfile")
            .field("listener_profile", &self.listener_profile)
            .field("transport_kind", &self.transport_kind)
            .field("binding_mode", &self.binding_mode)
            .field("tls_exporter_or_zeros", &"<REDACTED:32>")
            .finish()
    }
}

/// Append-only transcript byte builder.
pub struct Transcript {
    bytes: Vec<u8>,
}

impl Transcript {
    /// Start a transcript with its domain-separation tag.
    pub fn new(tag: &[u8]) -> Self {
        Self {
            bytes: tag.to_vec(),
        }
    }

    /// Append `u32` big-endian length prefix followed by `value`.
    pub fn bytes(&mut self, value: &[u8]) -> &mut Self {
        let len = u32::try_from(value.len()).expect("transcript field exceeds 4 GiB");
        self.bytes.extend_from_slice(&len.to_be_bytes());
        self.bytes.extend_from_slice(value);
        self
    }

    /// Append one byte.
    pub fn u8(&mut self, value: u8) -> &mut Self {
        self.bytes.push(value);
        self
    }

    /// Append a `u32` big-endian integer.
    pub fn u32(&mut self, value: u32) -> &mut Self {
        self.bytes.extend_from_slice(&value.to_be_bytes());
        self
    }

    /// Append a `u64` big-endian integer.
    pub fn u64(&mut self, value: u64) -> &mut Self {
        self.bytes.extend_from_slice(&value.to_be_bytes());
        self
    }

    /// Append a presence byte and, when present, length-delimited bytes.
    pub fn optional_bytes(&mut self, value: Option<&[u8]>) -> &mut Self {
        match value {
            Some(bytes) => {
                self.u8(1);
                self.bytes(bytes);
            }
            None => {
                self.u8(0);
            }
        }
        self
    }

    /// Append a presence byte and, when present, a big-endian `u32`.
    pub fn optional_u32(&mut self, value: Option<u32>) -> &mut Self {
        match value {
            Some(number) => {
                self.u8(1);
                self.u32(number);
            }
            None => {
                self.u8(0);
            }
        }
        self
    }

    /// Finish the transcript and return its bytes.
    pub fn finish(self) -> Vec<u8> {
        self.bytes
    }

    /// Finish the transcript and hash it with SHA-256.
    pub fn finish_hash(self) -> [u8; 32] {
        sha256(&self.bytes)
    }
}

/// Append a [`SessionBindingProfile`] in canonical order.
pub fn write_binding_profile(t: &mut Transcript, profile: &SessionBindingProfile) {
    t.bytes(profile.listener_profile.as_bytes())
        .u8(profile.transport_kind.as_u8())
        .u8(profile.binding_mode.as_u8())
        .bytes(&profile.tls_exporter_or_zeros);
}
