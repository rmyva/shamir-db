//! [`QuicError`].

use std::io;
use std::time::Duration;

use crate::limits;

/// Failure of the QUIC binding.
#[derive(Debug, thiserror::Error)]
pub enum QuicError {
    #[error("quic io: {0}")]
    Io(#[from] io::Error),
    #[error("quic tls config: {0}")]
    Tls(#[from] shamir_transport_tcp::tls::TlsConfigError),
    #[error("quic tls config: no TLS 1.3 initial cipher suite")]
    NoInitialCipherSuite,
    #[error("quic connect: {0}")]
    Connect(#[from] quinn::ConnectError),
    #[error("quic connection: {0}")]
    Connection(#[from] quinn::ConnectionError),
    #[error("quic: TLS exporter unavailable")]
    Exporter,
    #[error("webtransport settings: {0}")]
    Settings(#[from] web_transport_proto::SettingsError),
    #[error("webtransport request: {0}")]
    Request(#[from] web_transport_proto::ConnectError),
    #[error("webtransport: the stream does not belong to the session")]
    NotTheSessionStream,
}

impl QuicError {
    /// How long the peer stayed silent, when that is what failed.
    pub fn timed_out(&self) -> Option<Duration> {
        matches!(self, Self::Connection(quinn::ConnectionError::TimedOut))
            .then(|| Duration::from_millis(u64::from(limits::IDLE_TIMEOUT_MILLIS)))
    }

    /// As the `io::Error` a TCP caller would see.
    pub fn into_io(self) -> io::Error {
        match self {
            Self::Io(error) => error,
            Self::Connection(error) => error.into(),
            other => io::Error::other(other),
        }
    }
}
