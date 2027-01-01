//! [`QuicListener`]: the server side.

use std::future::Future;
use std::net::{SocketAddr, UdpSocket};
use std::sync::Arc;
use std::time::Duration;

use quinn::{Endpoint, EndpointConfig, TokioRuntime};

use super::tls::{server_config, webtransport_server_config};
use crate::channel::QuicConnection;
use crate::error::QuicError;
use crate::limits;

/// A bound UDP socket accepting QUIC connections.
pub struct QuicListener {
    endpoint: Endpoint,
    config: quinn::ServerConfig,
    addr: SocketAddr,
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
        let mut endpoint_config = EndpointConfig::default();
        endpoint_config.supported_versions(vec![limits::QUIC_V1]);
        let endpoint = Endpoint::new(
            endpoint_config,
            Some(config.clone()),
            UdpSocket::bind(addr)?,
            Arc::new(TokioRuntime),
        )?;
        let addr = endpoint.local_addr()?;
        Ok(Self {
            endpoint,
            config,
            addr,
        })
    }

    /// Replace an endpoint that stopped: give up its socket and bind the same
    /// address again, every `pause`, until it succeeds. `failed` sees each
    /// attempt that did not.
    pub async fn rebind(self, pause: Duration, mut failed: impl FnMut(&QuicError)) -> Self {
        let Self {
            endpoint,
            config,
            addr,
        } = self;
        drop(endpoint);
        loop {
            tokio::time::sleep(pause).await;
            match Self::with_config(addr, config.clone()) {
                Ok(listener) => return listener,
                Err(error) => failed(&error),
            }
        }
    }

    /// Stops the endpoint under its owner, as a dead socket would.
    #[cfg(test)]
    pub(crate) fn stop(&self) {
        self.endpoint.close(0u32.into(), b"");
    }

    /// Test-only alias of `stop` for dependent crates' regression
    /// tests, where the crate itself is not under `cfg(test)`; production
    /// builds never enable the feature.
    #[cfg(all(feature = "test-util", not(test)))]
    pub fn stop_for_test(&self) {
        self.endpoint.close(0u32.into(), b"");
    }

    /// The bound address.
    pub fn local_addr(&self) -> Result<SocketAddr, QuicError> {
        Ok(self.endpoint.local_addr()?)
    }

    /// The next connection attempt; `None` once the endpoint is closed or
    /// stopped ([`Self::rebind`]).
    /// Only an attempt whose address is validated is returned: every other is
    /// answered with a Retry, so a spoofed source address costs the caller nothing.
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

    /// As [`Self::handshake`], but `stopping` ends it with `None`: the peer, who
    /// may have finished the handshake on his side, then gets the code of a
    /// shutdown. A dropped handshake would tell him the code of an ordinary end.
    pub async fn handshake_unless(
        self,
        stopping: impl Future<Output = ()>,
    ) -> Result<Option<QuicConnection>, QuicError> {
        let mut connecting = self.incoming.accept()?;
        tokio::select! {
            biased;
            () = stopping => {
                // Always `Ok` on the side of a server.
                if let Ok((inner, _)) = connecting.into_0rtt() {
                    QuicConnection { inner }.close_for_shutdown();
                }
                Ok(None)
            }
            result = &mut connecting => Ok(Some(QuicConnection { inner: result? })),
        }
    }
}
