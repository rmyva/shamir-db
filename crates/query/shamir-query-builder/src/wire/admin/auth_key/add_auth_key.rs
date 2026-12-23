//! Builder for the enrollment-completion request (`AddAuthKey`, id 30).

use shamir_query_types::wire::DbRequest;

/// Builder for [`DbRequest::AddAuthKey`].
#[derive(Clone, Debug)]
pub struct AddAuthKey {
    /// Optional target username resolved by the server directory.
    for_user: Option<String>,
    /// The challenge id issued by the enrollment begin step.
    challenge_id: String,
    /// The raw public-key bytes.
    public_key: Vec<u8>,
    /// The new key's signature over the enrollment transcript.
    signature: Vec<u8>,
}

/// Complete an enrollment by submitting the challenge signature for the
/// public key.
pub fn add_auth_key(
    challenge_id: impl Into<String>,
    public_key: impl Into<Vec<u8>>,
    signature: impl Into<Vec<u8>>,
) -> AddAuthKey {
    AddAuthKey {
        for_user: None,
        challenge_id: challenge_id.into(),
        public_key: public_key.into(),
        signature: signature.into(),
    }
}

impl AddAuthKey {
    /// Complete the enrollment for one target username resolved by the
    /// server directory (superuser-class sessions only).
    pub fn for_user(mut self, for_user: impl Into<String>) -> Self {
        self.for_user = Some(for_user.into());
        self
    }

    /// Build the wire request.
    pub fn build(self) -> DbRequest {
        DbRequest::AddAuthKey {
            for_user: self.for_user,
            challenge_id: self.challenge_id,
            public_key: self.public_key,
            signature: self.signature,
        }
    }
}
