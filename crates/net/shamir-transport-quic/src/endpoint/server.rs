//! [`QuicListener`]: the server side.

use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use quinn::Endpoint;

use super::tls::{server_config, webtransport_server_config};
use crate::channel::QuicConnection;
use crate::error::QuicError;
use crate::limits;

/// A bound UDP socket accepting QUIC connections.
pub struct QuicListener {
    endpoint: Endpoint,
    handshakes: Arc<AtomicUsize>,
    pub(crate) retry_threshold: usize,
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
        Ok(Self {
            endpoint,
            handshakes: Arc::new(AtomicUsize::new(0)),
            retry_threshold: limits::RETRY_HANDSHAKE_THRESHOLD,
        })
    }

    /// The bound address.
    pub fn local_addr(&self) -> Result<SocketAddr, QuicError> {
        Ok(self.endpoint.local_addr()?)
    }

    /// The next connection attempt; `None` once the endpoint is closed. Under
    /// load an attempt from an unvalidated address is answered with a Retry
    /// and not returned.
    pub async fn accept(&self) -> Option<QuicIncoming> {
        loop {
            let incoming = self.endpoint.accept().await?;
            let loaded = self.handshakes.load(Ordering::Relaxed) >= self.retry_threshold;
            if loaded && !incoming.remote_address_validated() && incoming.may_retry() {
                // Cannot fail: `may_retry` held.
                let _ = incoming.retry();
                continue;
            }
            return Some(QuicIncoming {
                incoming,
                slot: HandshakeSlot::take(&self.handshakes),
            });
        }
    }

    /// Refuse new attempts, then wait for up to `grace` until the closed
    /// connections have told their peers.
    pub async fn drain(&self, grace: Duration) {
        self.endpoint.set_server_config(None);
        let _ = tokio::time::timeout(grace, self.endpoint.wait_idle()).await;
    }
}

/// One open handshake.
struct HandshakeSlot(Arc<AtomicUsize>);

impl HandshakeSlot {
    fn take(count: &Arc<AtomicUsize>) -> Self {
        count.fetch_add(1, Ordering::Relaxed);
        Self(Arc::clone(count))
    }
}

impl Drop for HandshakeSlot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

/// A connection attempt whose handshake has not run.
pub struct QuicIncoming {
    incoming: quinn::Incoming,
    slot: HandshakeSlot,
}

impl QuicIncoming {
    /// The peer's address.
    pub fn remote_address(&self) -> SocketAddr {
        self.incoming.remote_address()
    }

    /// Reject the attempt.
    pub fn refuse(self) {
        self.incoming.refuse();
    }

    /// Run the handshake. The caller bounds it in time.
    pub async fn handshake(self) -> Result<QuicConnection, QuicError> {
        let Self { incoming, slot } = self;
        let inner = incoming.accept()?.await?;
        drop(slot);
        Ok(QuicConnection { inner })
    }
}
