//! Why a connection closed.

use std::sync::Arc;

/// Why the connection reached its terminal closed state. Shared by every
/// waiter and registry after shutdown; the first cause recorded wins.
#[non_exhaustive]
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CloseCause {
    /// Server closed its write side / peer EOF.
    PeerEof,
    /// Read error from the transport (formatted `std::io::Error`).
    Io(Arc<str>),
    /// An invalid post-handshake frame was received.
    Protocol(Arc<str>),
    /// The connection cannot allocate another unique request id.
    RequestIdExhausted,
    /// Explicit [`Client::close()`](crate::Client::close).
    LocalClose,
    /// The [`Client`](crate::Client) was dropped without an explicit close.
    ClientDropped,
    /// The background reader task was aborted/cancelled before its loop ran
    /// to completion.
    ReaderCancelled,
    /// The request sequence claimer overflowed its allocated space.
    SequenceExhausted,
    /// [`Client::change_password`](crate::Client::change_password) succeeded:
    /// the server ended every session of the account.
    PasswordChanged,
}

impl std::fmt::Display for CloseCause {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            CloseCause::PeerEof => write!(f, "peer eof"),
            CloseCause::Io(e) => write!(f, "io: {e}"),
            CloseCause::Protocol(e) => write!(f, "protocol: {e}"),
            CloseCause::RequestIdExhausted => write!(f, "request id exhausted"),
            CloseCause::LocalClose => write!(f, "local close"),
            CloseCause::ClientDropped => write!(f, "client dropped"),
            CloseCause::ReaderCancelled => write!(f, "reader cancelled"),
            CloseCause::SequenceExhausted => write!(f, "sequence exhausted"),
            CloseCause::PasswordChanged => write!(
                f,
                "password changed: the server ended every session of this account; \
                 log in with the new password"
            ),
        }
    }
}
