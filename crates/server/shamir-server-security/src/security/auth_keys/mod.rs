//! Authentication-key records, credential metadata and key-admin policy.

pub mod audit;
pub mod errors;
pub mod policy;
pub mod record;
pub mod recovery;

pub use audit::{AuthKeyAuditAction, AuthKeyAuditRecord};
pub use errors::{AuthKeyEnrollError, AuthKeyRevokeError};
pub use policy::{
    authorize_key_admin, KeyAdminAction, KeyAdminCaller, KeyAdminChannel, KeyAdminDenial,
};
pub use record::{
    auth_key_fingerprint, AuthCredentialMetadata, AuthKeyEnrollment, AuthKeyEnrollmentOutcome,
    AuthKeyRecord, AuthKeyRevocationOutcome, ED25519_PUBLIC_KEY_BYTES,
    MAX_ACTIVE_AUTH_KEYS_PER_USER, MAX_AUTH_KEY_KID_BYTES, MAX_AUTH_KEY_LABEL_BYTES,
    MAX_REVOKED_AUTH_KEY_HISTORY_PER_USER,
};
pub use recovery::{release_restored_quarantine, QuarantineReleaseError};

#[cfg(test)]
mod tests;
