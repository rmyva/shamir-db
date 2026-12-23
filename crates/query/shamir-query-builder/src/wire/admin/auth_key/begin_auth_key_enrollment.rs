//! Builder for the enrollment-start request (`BeginAuthKeyEnrollment`,
//! id 29).

use shamir_query_types::wire::{AuthKeyAlgorithm, DbRequest};

/// Builder for [`DbRequest::BeginAuthKeyEnrollment`].
#[derive(Clone, Debug)]
pub struct BeginAuthKeyEnrollment {
    /// Optional target username resolved by the server directory.
    for_user: Option<String>,
    /// The key's signature algorithm.
    algorithm: AuthKeyAlgorithm,
    /// The raw public-key bytes.
    public_key: Vec<u8>,
    /// Caller-supplied display label.
    label: String,
}

/// Begin enrolling a new authentication key; the server replies with a
/// challenge that the new key signs inside the enrollment transcript.
pub fn begin_auth_key_enrollment(
    algorithm: AuthKeyAlgorithm,
    public_key: impl Into<Vec<u8>>,
    label: impl Into<String>,
) -> BeginAuthKeyEnrollment {
    BeginAuthKeyEnrollment {
        for_user: None,
        algorithm,
        public_key: public_key.into(),
        label: label.into(),
    }
}

impl BeginAuthKeyEnrollment {
    /// Enroll the key for one target username resolved by the server
    /// directory (superuser-class sessions only).
    pub fn for_user(mut self, for_user: impl Into<String>) -> Self {
        self.for_user = Some(for_user.into());
        self
    }

    /// Build the wire request.
    pub fn build(self) -> DbRequest {
        DbRequest::BeginAuthKeyEnrollment {
            for_user: self.for_user,
            algorithm: self.algorithm,
            public_key: self.public_key,
            label: self.label,
        }
    }
}
