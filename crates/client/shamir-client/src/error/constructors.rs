//! How the crate builds a [`ClientError`] from the failures below it.

use super::{ClientError, IdentityFailure, PendingRotation, ServerIdentityChange};

impl From<rustls::Error> for ClientError {
    fn from(e: rustls::Error) -> Self {
        ClientError::Tls {
            context: "rustls",
            source: Box::new(e),
        }
    }
}

impl ClientError {
    /// TLS failure with a typed source (rustls, pki-types, config build).
    pub(crate) fn tls(
        context: &'static str,
        source: impl Into<Box<dyn std::error::Error + Send + Sync>>,
    ) -> Self {
        ClientError::Tls {
            context,
            source: source.into(),
        }
    }

    /// Wire send/read failure; the typed `std::io::Error` source survives.
    pub(crate) fn transport(
        context: &'static str,
        source: shamir_transport_tcp::framing::FrameError,
    ) -> Self {
        ClientError::Transport { context, source }
    }

    /// Handshake failure carrying no typed source (plain diagnostic).
    pub(crate) fn handshake(context: impl Into<String>) -> Self {
        ClientError::Handshake {
            context: context.into(),
            source: None,
        }
    }

    /// Handshake failure carrying a typed source (SCRAM `model::Error`,
    /// tokio `JoinError`, …); the source joins the error chain. A server
    /// identity failure is [`ClientError::ServerIdentityChanged`].
    pub(crate) fn handshake_with(
        context: impl Into<String>,
        source: impl Into<Box<dyn std::error::Error + Send + Sync>>,
    ) -> Self {
        let source = source.into();
        let detail = source.to_string();
        let context = context.into();
        let context = if context == detail {
            context
        } else {
            format!("{context}: {detail}")
        };
        match source.downcast::<shamir_connect::Error>() {
            Ok(cause)
                if matches!(
                    *cause,
                    shamir_connect::Error::ServerIdentityChanged
                        | shamir_connect::Error::ServerSignatureInvalid
                ) =>
            {
                let reason = if matches!(*cause, shamir_connect::Error::ServerSignatureInvalid) {
                    IdentityFailure::IdentitySigInvalid
                } else {
                    IdentityFailure::PinMismatch
                };
                Self::ServerIdentityChanged(Box::new(ServerIdentityChange {
                    context,
                    reason,
                    presented_pin: None,
                    rotation: None,
                    cause: *cause,
                }))
            }
            Ok(cause) => ClientError::Handshake {
                context,
                source: Some(cause),
            },
            Err(source) => ClientError::Handshake {
                context,
                source: Some(source),
            },
        }
    }

    /// Record the key an identity failure was raised about.
    pub(crate) fn presenting(mut self, server_pin: [u8; 32]) -> Self {
        if let Self::ServerIdentityChanged(change) = &mut self {
            change.presented_pin = Some(server_pin);
        }
        self
    }

    /// Name the failure where the step knows better than its cause does.
    pub(crate) fn failed_as(mut self, reason: IdentityFailure) -> Self {
        if let Self::ServerIdentityChanged(change) = &mut self {
            change.reason = reason;
        }
        self
    }

    /// The pinned key was rotated: the server proved `rotation` and the caller
    /// decides.
    pub(crate) fn rotation_pending(rotation: PendingRotation) -> Self {
        Self::ServerIdentityChanged(Box::new(ServerIdentityChange {
            context: format!(
                "server identity rotation pending: transition until {}",
                rotation.transition_until_ns
            ),
            reason: IdentityFailure::PinMismatch,
            presented_pin: Some(rotation.new_pin),
            rotation: Some(rotation),
            cause: shamir_connect::Error::ServerIdentityChanged,
        }))
    }
}

/// Map a [`shamir_query_builder::batch::BuildError`] into a [`ClientError`] — the
/// single conversion used by every call site that turns a builder `Batch`
/// into a sent request via `try_build` (batch validation must surface, never
/// silently drop deferred registration errors).
pub(crate) fn client_batch_error(e: shamir_query_builder::batch::BuildError) -> ClientError {
    ClientError::Protocol(format!("batch validation: {e}"))
}
