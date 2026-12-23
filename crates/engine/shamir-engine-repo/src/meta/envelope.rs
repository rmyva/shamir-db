//! Versioned envelope for engine metadata.
//!
//! Wraps every persisted `__meta__/*` payload in
//! `[magic="SDP1"][version: u16][written_at_nanos: u64][payload: T]` so future
//! migrations can dispatch on `version` without ambiguity. Records still
//! carrying the retired `"SDB2"` magic are a typed old-format refusal, never a
//! decode attempt.

pub use shamir_index::{MetaEnvelope, MetaError, ENVELOPE_MAGIC, ENVELOPE_VERSION};
