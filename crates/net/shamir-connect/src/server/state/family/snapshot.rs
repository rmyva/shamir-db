//! Session family generation snapshots and limit constants.

use crate::common::credential::HolderVerifier;
use crate::common::handle::{
    ConnectionNonce, Generation, GenerationNonce, HandleDigest, SessionHandle, SessionIdentity,
};
use crate::common::time::ns;
use crate::common::transcript::SessionBindingProfile;

/// Maximum concurrent session families per user.
pub const MAX_FAMILIES_PER_USER: usize = 16;

/// Maximum concurrent session families per node.
pub const MAX_FAMILIES_PER_NODE: usize = 16_384;

/// Maximum concurrent admissions per session family.
pub const MAX_ADMISSIONS_PER_FAMILY: usize = 64;

/// Idle session time-to-live in nanoseconds.
pub const SESSION_IDLE_TTL_NS: u64 = 15 * ns::MINUTE;

/// Absolute session time-to-live in nanoseconds.
pub const SESSION_ABSOLUTE_TTL_NS: u64 = 8 * ns::HOUR;

/// Admission caps and lifetimes for the session family store.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FamilyLimits {
    /// Maximum concurrent families per user.
    pub max_per_user: usize,
    /// Maximum concurrent families per node.
    pub max_per_node: usize,
    /// Maximum concurrent admissions per family.
    pub max_admissions_per_family: usize,
    /// Idle time-to-live in nanoseconds.
    pub idle_ttl_ns: u64,
    /// Absolute time-to-live in nanoseconds.
    pub absolute_ttl_ns: u64,
}

impl Default for FamilyLimits {
    fn default() -> Self {
        Self {
            max_per_user: MAX_FAMILIES_PER_USER,
            max_per_node: MAX_FAMILIES_PER_NODE,
            max_admissions_per_family: MAX_ADMISSIONS_PER_FAMILY,
            idle_ttl_ns: SESSION_IDLE_TTL_NS,
            absolute_ttl_ns: SESSION_ABSOLUTE_TTL_NS,
        }
    }
}

/// Inputs for opening a brand-new session family.
#[derive(Clone)]
pub struct NewFamily {
    /// Owner user id.
    pub user_id: [u8; 16],
    /// Credential key identifier.
    pub credential_id: String,
    /// Credential epoch.
    pub credential_epoch: u64,
    /// Target audience.
    pub audience: String,
    /// Optional origin.
    pub origin: Option<String>,
    /// Channel binding profile.
    pub binding: SessionBindingProfile,
    /// Verified holder key.
    pub holder: HolderVerifier,
}

impl core::fmt::Debug for NewFamily {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("NewFamily")
            .field("user_id", &"<REDACTED>")
            .field("credential_id", &self.credential_id)
            .field("credential_epoch", &self.credential_epoch)
            .field("audience", &self.audience)
            .field("origin", &self.origin)
            .field("binding", &self.binding)
            .field("holder", &"<REDACTED>")
            .finish()
    }
}

/// One live generation of a session family.
#[derive(Clone)]
pub struct FamilyGenerationSnapshot {
    /// Internal session identity of the family.
    pub internal_identity: SessionIdentity,
    /// Owner user id.
    pub user_id: [u8; 16],
    /// Credential key identifier.
    pub credential_id: String,
    /// Credential epoch.
    pub credential_epoch: u64,
    /// Target audience.
    pub audience: String,
    /// Optional origin.
    pub origin: Option<String>,
    /// Channel binding profile.
    pub binding: SessionBindingProfile,
    /// Verified holder key.
    pub holder: HolderVerifier,
    /// Live session handle.
    pub handle: SessionHandle,
    /// Digest of the live session handle.
    pub handle_digest: HandleDigest,
    /// Live generation number.
    pub generation: Generation,
    /// Live generation nonce.
    pub generation_nonce: GenerationNonce,
    /// Live connection nonce.
    pub connection_nonce: ConnectionNonce,
    /// Creation timestamp in Unix nanoseconds.
    pub created_at_ns: u64,
}

impl core::fmt::Debug for FamilyGenerationSnapshot {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("FamilyGenerationSnapshot")
            .field("internal_identity", &"<REDACTED>")
            .field("user_id", &"<REDACTED>")
            .field("credential_id", &self.credential_id)
            .field("credential_epoch", &self.credential_epoch)
            .field("audience", &self.audience)
            .field("origin", &self.origin)
            .field("binding", &self.binding)
            .field("holder", &"<REDACTED>")
            .field("handle", &"<REDACTED>")
            .field("handle_digest", &"<REDACTED>")
            .field("generation", &self.generation.as_u64())
            .field("generation_nonce", &"<REDACTED>")
            .field("connection_nonce", &"<REDACTED>")
            .field("created_at_ns", &self.created_at_ns)
            .finish()
    }
}

impl FamilyGenerationSnapshot {
    /// Build the next generation snapshot from a generation update.
    pub(crate) fn successor(&self, update: GenerationUpdate) -> Self {
        Self {
            internal_identity: self.internal_identity,
            user_id: self.user_id,
            credential_id: self.credential_id.clone(),
            credential_epoch: self.credential_epoch,
            audience: self.audience.clone(),
            origin: update.origin,
            binding: update.binding,
            holder: self.holder.clone(),
            handle: update.handle,
            handle_digest: update.handle_digest,
            generation: update.generation,
            generation_nonce: update.generation_nonce,
            connection_nonce: update.connection_nonce,
            created_at_ns: self.created_at_ns,
        }
    }
}

/// Fields replaced when a family advances to a new generation.
pub(crate) struct GenerationUpdate {
    pub handle: SessionHandle,
    pub handle_digest: HandleDigest,
    pub generation: Generation,
    pub generation_nonce: GenerationNonce,
    pub connection_nonce: ConnectionNonce,
    pub binding: SessionBindingProfile,
    pub origin: Option<String>,
}

/// Result of opening a brand-new session family.
#[derive(Clone)]
pub struct OpenedFamily {
    /// Idle families of the same user evicted to make room (spec §7.4); the
    /// caller drops their session rows.
    pub evicted: Vec<SessionIdentity>,
    /// Internal session identity of the family.
    pub internal_identity: SessionIdentity,
    /// Live session handle.
    pub handle: SessionHandle,
    /// Live generation number.
    pub generation: Generation,
    /// Live generation nonce.
    pub generation_nonce: GenerationNonce,
}

impl core::fmt::Debug for OpenedFamily {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("OpenedFamily")
            .field("internal_identity", &"<REDACTED>")
            .field("handle", &"<REDACTED>")
            .field("generation", &self.generation.as_u64())
            .field("generation_nonce", &"<REDACTED>")
            .finish()
    }
}

/// A freshly opened REST session of a family.
#[derive(Clone)]
pub struct RestSessionGrant {
    /// The REST handle; it is never the stream handle.
    pub handle: SessionHandle,
    /// The family generation the REST session belongs to.
    pub generation: Generation,
    /// Nonce bound into every REST request proof.
    pub generation_nonce: GenerationNonce,
    /// Login time of the family.
    pub created_at_ns: u64,
    /// Smallest query-language major the server supports; the store does
    /// not know the version list, so the caller threads it in.
    pub query_version_min: u8,
    /// Largest query-language major the server supports.
    pub query_version_max: u8,
}

impl core::fmt::Debug for RestSessionGrant {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("RestSessionGrant")
            .field("generation", &self.generation.as_u64())
            .finish_non_exhaustive()
    }
}

/// Result of a successful rotation.
#[derive(Clone)]
pub struct RotationOutcome {
    /// Internal session identity of the family.
    pub internal_identity: SessionIdentity,
    /// New live session handle.
    pub handle: SessionHandle,
    /// New live generation number.
    pub generation: Generation,
    /// New live generation nonce.
    pub generation_nonce: GenerationNonce,
}

impl core::fmt::Debug for RotationOutcome {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("RotationOutcome")
            .field("internal_identity", &"<REDACTED>")
            .field("handle", &"<REDACTED>")
            .field("generation", &self.generation.as_u64())
            .field("generation_nonce", &"<REDACTED>")
            .finish()
    }
}

/// Result of a successful reconnection.
#[derive(Clone)]
pub struct ReconnectOutcome {
    /// Internal session identity of the family.
    pub internal_identity: SessionIdentity,
    /// New live session handle.
    pub handle: SessionHandle,
    /// New live generation number.
    pub generation: Generation,
    /// New live generation nonce.
    pub generation_nonce: GenerationNonce,
    /// New live connection nonce.
    pub connection_nonce: ConnectionNonce,
}

impl core::fmt::Debug for ReconnectOutcome {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("ReconnectOutcome")
            .field("internal_identity", &"<REDACTED>")
            .field("handle", &"<REDACTED>")
            .field("generation", &self.generation.as_u64())
            .field("generation_nonce", &"<REDACTED>")
            .field("connection_nonce", &"<REDACTED>")
            .finish()
    }
}
