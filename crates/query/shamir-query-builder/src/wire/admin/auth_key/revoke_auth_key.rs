//! Builder for the key-revocation request (`RevokeAuthKey`, id 31).

use shamir_query_types::wire::DbRequest;

/// Builder for [`DbRequest::RevokeAuthKey`].
#[derive(Clone, Debug)]
pub struct RevokeAuthKey {
    /// Optional target username resolved by the server directory.
    for_user: Option<String>,
    /// The key identifier to revoke.
    kid: String,
}

/// Revoke an authentication key by its identifier.
pub fn revoke_auth_key(kid: impl Into<String>) -> RevokeAuthKey {
    RevokeAuthKey {
        for_user: None,
        kid: kid.into(),
    }
}

impl RevokeAuthKey {
    /// Revoke the key of one target username resolved by the server
    /// directory (superuser-class sessions only).
    pub fn for_user(mut self, for_user: impl Into<String>) -> Self {
        self.for_user = Some(for_user.into());
        self
    }

    /// Build the wire request.
    pub fn build(self) -> DbRequest {
        DbRequest::RevokeAuthKey {
            for_user: self.for_user,
            kid: self.kid,
        }
    }
}
