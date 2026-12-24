//! What failed about the server's identity.

use thiserror::Error;

/// A signed rotation of the server identity key, verified against the pin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingRotation {
    pub previous_pin: [u8; 32],
    pub new_pin: [u8; 32],
    /// End of the overlap window, unix nanoseconds.
    pub transition_until_ns: u64,
}

/// What failed about the server's identity, with the names every SDK reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum IdentityFailure {
    /// The server's key is not the pinned one.
    PinMismatch,
    /// The server did not prove the key it presented.
    IdentitySigInvalid,
}

impl IdentityFailure {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::PinMismatch => "pin_mismatch",
            Self::IdentitySigInvalid => "identity_sig_invalid",
        }
    }
}

/// Why [`ClientError::ServerIdentityChanged`] was raised.
#[derive(Debug, Error)]
#[error("handshake: {context}")]
pub struct ServerIdentityChange {
    /// Failure description, naming the handshake step.
    pub context: String,
    pub reason: IdentityFailure,
    /// `SHA256(server_pub_key)` the server presented, where the step knows it.
    pub presented_pin: Option<[u8; 32]>,
    /// The server's signed rotation away from the pinned key, when there is
    /// one. It is never accepted by itself: confirm `new_pin` out of band,
    /// then pass it as `trusted_pin`.
    pub rotation: Option<PendingRotation>,
    /// `ServerIdentityChanged` or `ServerSignatureInvalid`.
    #[source]
    pub cause: shamir_connect::Error,
}
