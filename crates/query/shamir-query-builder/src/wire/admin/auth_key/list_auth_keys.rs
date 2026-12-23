//! Builder for the key-listing request (`ListAuthKeys`, id 28).

use shamir_query_types::wire::DbRequest;

/// Builder for [`DbRequest::ListAuthKeys`].
#[derive(Clone, Debug)]
pub struct ListAuthKeys {
    /// Optional target username resolved by the server directory.
    for_user: Option<String>,
}

/// Build an authentication-key listing request for the caller's own keys.
pub fn list_auth_keys() -> ListAuthKeys {
    ListAuthKeys { for_user: None }
}

impl ListAuthKeys {
    /// Scope the listing to one target username resolved by the server
    /// directory (superuser-class sessions only).
    pub fn for_user(mut self, for_user: impl Into<String>) -> Self {
        self.for_user = Some(for_user.into());
        self
    }

    /// Build the wire request.
    pub fn build(self) -> DbRequest {
        DbRequest::ListAuthKeys {
            for_user: self.for_user,
        }
    }
}
