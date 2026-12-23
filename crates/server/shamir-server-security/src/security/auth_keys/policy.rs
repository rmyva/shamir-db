//! Pure authority policy for authentication-key administration.

/// Key-administration action.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyAdminAction {
    /// List a user's keys.
    List,
    /// Enroll a new key.
    Add,
    /// Revoke an existing key.
    Revoke,
}

/// Channel a key-administration request arrived on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyAdminChannel {
    /// Pinned native transport.
    Native,
    /// Secured local administration IPC.
    LocalIpc,
    /// Browser-profile connection (never carries credential administration).
    Browser,
    /// Database REST surface (never carries credential administration).
    Rest,
}

impl KeyAdminChannel {
    /// Whether this channel may carry credential administration.
    pub const fn allows_credential_admin(self) -> bool {
        matches!(self, Self::Native | Self::LocalIpc)
    }
}

/// Caller facts for a key-administration authorization decision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyAdminCaller {
    /// Immutable caller user id.
    pub user_id: [u8; 16],
    /// Whether the caller holds administrator (superuser) authorization.
    pub superuser: bool,
    /// Whether this session completed fresh primary authentication.
    pub fresh_primary_auth: bool,
    /// Channel the request arrived on.
    pub channel: KeyAdminChannel,
}

/// Why a key-administration request was denied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyAdminDenial {
    /// The channel never carries credential administration.
    ChannelNotAllowed,
    /// Fresh primary authentication is required.
    FreshAuthRequired,
    /// Another account's keys require administrator authorization.
    NotAdministrator,
}

/// Decide whether `caller` may apply `_action` to `target_user_id`.
///
/// Credential administration requires a native or local IPC channel and
/// fresh primary authentication. Managing another account's keys also
/// requires administrator authorization.
pub fn authorize_key_admin(
    caller: &KeyAdminCaller,
    target_user_id: [u8; 16],
    _action: KeyAdminAction,
) -> Result<(), KeyAdminDenial> {
    if !caller.channel.allows_credential_admin() {
        return Err(KeyAdminDenial::ChannelNotAllowed);
    }
    if !caller.fresh_primary_auth {
        return Err(KeyAdminDenial::FreshAuthRequired);
    }
    if caller.user_id == target_user_id || caller.superuser {
        Ok(())
    } else {
        Err(KeyAdminDenial::NotAdministrator)
    }
}
