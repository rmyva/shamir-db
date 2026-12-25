//! [`QuicListener`]: the server side.

use std::net::SocketAddr;
use std::time::Duration;

use quinn::Endpoint;

use super::tls::{server_config, webtransport_server_config};
use crate::channel::QuicConnection;
use crate::error::QuicError;

/// A bound UDP socket accepting QUIC connections.
pub struct QuicListener {
    endpoint: Endpoint,
}

impl QuicListener {
    /// Bind `addr` with the certificate of `tls`. Needs a tokio runtime.
    pub fn bind(addr: SocketAddr, tls: &rustls::ServerConfig) -> Result<Self, QuicError> {
        Self::with_config(addr, server_config(tls)?)
    }

    /// As [`Self::bind`] for browsers: ALPN `h3`, served with
    /// [`QuicConnection::accept_webtransport`].
    pub fn bind_webtransport(
        addr: SocketAddr,
        tls: &rustls::ServerConfig,
    ) -> Result<Self, QuicError> {
        Self::with_config(addr, webtransport_server_config(tls)?)
    }

    fn with_config(addr: SocketAddr, config: quinn::ServerConfig) -> Result<Self, QuicError> {
        let endpoint = Endpoint::server(config, addr)?;
        Ok(Self { endpoint })
    }

    /// The bound address.
    pub fn local_addr(&self) -> Result<SocketAddr, QuicError> {
        Ok(self.endpoint.local_addr()?)
    }

    /// The next connection attempt; `None` once the endpoint is closed. Only an
    /// attempt whose address is validated is returned: every other is answered
    /// with a Retry, so a spoofed source address costs the caller nothing.
    pub async fn accept(&self) -> Option<QuicIncoming> {
        loop {
            let incoming = self.endpoint.accept().await?;
            if incoming.remote_address_validated() {
                return Some(QuicIncoming { incoming });
            }
            if incoming.may_retry() {
                // Cannot fail: `may_retry` held.
                let _ = incoming.retry();
            } else {
                incoming.ignore();
            }
        }
    }

    /// Refuse new attempts, then wait for up to `grace` until the closed
    /// connections have told their peers.
    pub async fn drain(&self, grace: Duration) {
        self.endpoint.set_server_config(None);
        let _ = tokio::time::timeout(grace, self.endpoint.wait_idle()).await;
    }
}

/// A connection attempt whose handshake has not run.
pub struct QuicIncoming {
    incoming: quinn::Incoming,
}

impl QuicIncoming {
    /// The peer's address.
    pub fn remote_address(&self) -> SocketAddr {
        self.incoming.remote_address()
    }

    #[cfg(test)]
    pub(crate) fn address_validated(&self) -> bool {
        self.incoming.remote_address_validated()
    }

    /// Reject the attempt.
    pub fn refuse(self) {
        self.incoming.refuse();
    }

    /// Run the handshake. The caller bounds it in time.
    pub async fn handshake(self) -> Result<QuicConnection, QuicError> {
        let inner = self.incoming.accept()?.await?;
        Ok(QuicConnection { inner })
    }
}
