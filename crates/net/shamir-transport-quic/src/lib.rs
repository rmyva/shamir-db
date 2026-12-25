//! QUIC v1 transport binding.
//!
//! One connection carries exactly one bidirectional stream, opened by the
//! client. The stream carries the byte stream of TCP+TLS (the length-prefix
//! framing of `shamir-transport-tcp`), so the framing code is reused as is.
//! Further streams, unidirectional streams and datagrams are not granted.
//! No 0-RTT and no session tickets. Multiplexing over streams is a later step.
//!
//! Browsers reach the same byte stream through WebTransport over HTTP/3
//! ([`QuicListener::bind_webtransport`]).
//!
//! See `docs/guide-docs/client-server-protocol-spec/TRANSPORT_QUIC.md`.

#![forbid(unsafe_code)]

mod channel;
mod endpoint;
mod error;
pub mod limits;
#[cfg(test)]
mod tests;
mod webtransport;

pub use channel::{Delivery, QuicConnection, QuicStream};
pub use endpoint::{connect, QuicIncoming, QuicListener};
pub use error::QuicError;
pub use webtransport::{Refusal, WebTransportRequest};
