//! The transports a [`ReconnectState`] can resume on.

use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;

use rustls::crypto::aws_lc_rs::default_provider;
use tokio::io::AsyncRead;

use shamir_types::core::own_frame::on_heap;

use super::state::ReconnectState;
use crate::client::session::client::Client;
use crate::client::session::entry::{
    bound_handshake, phase_name, PHASE_QUIC, PHASE_RECONNECT, PHASE_TCP,
};
use crate::client::session::options::{
    effective_timeout, ReconnectLocalOptions, ReconnectOptions, DEFAULT_HANDSHAKE_TIMEOUT,
};
use crate::client::transport::{
    dial_ipc, dial_quic, dial_tcp_plain, dial_tcp_tls, dial_ws_browser, dial_ws_native, Dialed,
    LifecycleHooks, WssTrust,
};
use crate::error::ClientError;

impl ReconnectState {
    /// The reconnect exchange on a dialed transport, and the new client.
    async fn resume_on<R>(
        &self,
        mut dialed: Dialed<R>,
        request_timeout: Option<std::time::Duration>,
        phase: &AtomicU8,
    ) -> Result<Client, ClientError>
    where
        R: AsyncRead + Unpin + Send + 'static,
    {
        let mut meta = on_heap(|| {
            self.exchange(
                &mut dialed.read,
                &mut dialed.write,
                dialed.binding,
                Some(phase),
            )
        })
        .await?;
        meta.request_timeout = request_timeout.or(self.request_timeout);
        Ok(Client::assemble(
            dialed.read,
            dialed.write,
            meta,
            LifecycleHooks::default(),
        ))
    }

    /// Resume the session on a fresh TCP+TLS connection; see
    /// [`Client::reconnect`].
    pub async fn reconnect(&self, opts: ReconnectOptions) -> Result<Client, ClientError> {
        let _ = default_provider().install_default();
        let limit = effective_timeout(opts.handshake_timeout, Some(DEFAULT_HANDSHAKE_TIMEOUT));
        let budget = limit.unwrap_or_default();
        let deadline = limit.map(|d| tokio::time::Instant::now() + d);
        let phase = Arc::new(AtomicU8::new(PHASE_TCP));
        let fut = async {
            let dialed = on_heap(|| {
                dial_tcp_tls(
                    opts.addr,
                    &opts.server_name,
                    opts.connect_timeout,
                    Some(phase.as_ref()),
                )
            })
            .await?;
            self.resume_on(dialed, opts.request_timeout, phase.as_ref())
                .await
        };
        match deadline {
            None => fut.await,
            Some(dl) => tokio::time::timeout_at(dl, fut).await.map_err(|_| {
                ClientError::HandshakeTimeout(
                    budget,
                    Arc::from(phase_name(phase.load(Ordering::Relaxed))),
                )
            })?,
        }
    }

    /// Resume over plain loopback TCP (no TLS). Same loopback-only refusal as
    /// [`Client::connect_key_plain`]; `opts.server_name` is ignored.
    pub async fn reconnect_plain(&self, opts: ReconnectOptions) -> Result<Client, ClientError> {
        if !opts.addr.ip().to_canonical().is_loopback() {
            return Err(ClientError::handshake("plain TCP is loopback-only"));
        }
        let limit = effective_timeout(opts.handshake_timeout, Some(DEFAULT_HANDSHAKE_TIMEOUT));
        let budget = limit.unwrap_or_default();
        let deadline = limit.map(|d| tokio::time::Instant::now() + d);
        let phase = Arc::new(AtomicU8::new(PHASE_TCP));
        let fut = async {
            let dialed = on_heap(|| dial_tcp_plain(opts.addr, opts.connect_timeout)).await?;
            self.resume_on(dialed, opts.request_timeout, phase.as_ref())
                .await
        };
        match deadline {
            None => fut.await,
            Some(dl) => tokio::time::timeout_at(dl, fut).await.map_err(|_| {
                ClientError::HandshakeTimeout(
                    budget,
                    Arc::from(phase_name(phase.load(Ordering::Relaxed))),
                )
            })?,
        }
    }

    /// Resume over local IPC (Unix domain socket / Windows Named Pipe). No
    /// TLS, as [`Client::connect_local`].
    pub async fn reconnect_local(
        &self,
        opts: ReconnectLocalOptions,
    ) -> Result<Client, ClientError> {
        let phase = AtomicU8::new(PHASE_RECONNECT);
        let fut = async {
            let dialed = on_heap(|| dial_ipc(&opts.addr, opts.connect_timeout)).await?;
            self.resume_on(dialed, opts.request_timeout, &phase).await
        };
        bound_handshake(opts.handshake_timeout, &phase, fut).await
    }

    /// Resume over a QUIC listener; see [`Client::connect_quic`].
    pub async fn reconnect_quic(&self, opts: ReconnectOptions) -> Result<Client, ClientError> {
        let _ = default_provider().install_default();
        let phase = Arc::new(AtomicU8::new(PHASE_QUIC));
        let fut = async {
            let dialed = on_heap(|| {
                dial_quic(
                    opts.addr,
                    &opts.server_name,
                    opts.connect_timeout,
                    Some(phase.as_ref()),
                )
            })
            .await?;
            self.resume_on(dialed, opts.request_timeout, phase.as_ref())
                .await
        };
        bound_handshake(opts.handshake_timeout, &phase, fut).await
    }

    /// Resume over the native WebSocket listener.
    pub async fn reconnect_ws(&self, opts: ReconnectOptions) -> Result<Client, ClientError> {
        let _ = default_provider().install_default();
        let phase = Arc::new(AtomicU8::new(PHASE_TCP));
        let fut = async {
            let dialed = on_heap(|| {
                dial_ws_native(
                    opts.addr,
                    &opts.server_name,
                    opts.connect_timeout,
                    Some(phase.as_ref()),
                )
            })
            .await?;
            self.resume_on(dialed, opts.request_timeout, phase.as_ref())
                .await
        };
        bound_handshake(opts.handshake_timeout, &phase, fut).await
    }

    /// Resume a browser-profile session (binding mode 0x02) on a fresh
    /// WebSocket connection. The upgrade sends the `Origin` the session was
    /// opened with; `trust` authenticates the TLS server as in
    /// [`Client::connect_ws_browser`].
    pub async fn reconnect_ws_browser(
        &self,
        opts: ReconnectOptions,
        trust: WssTrust,
    ) -> Result<Client, ClientError> {
        let _ = default_provider().install_default();
        let origin = self
            .origin
            .as_deref()
            .ok_or_else(|| ClientError::handshake("session was not opened with an Origin"))?;
        let phase = Arc::new(AtomicU8::new(PHASE_TCP));
        let fut = async {
            let dialed = on_heap(|| {
                dial_ws_browser(
                    opts.addr,
                    &opts.server_name,
                    origin,
                    &trust,
                    opts.connect_timeout,
                    Some(phase.as_ref()),
                )
            })
            .await?;
            self.resume_on(dialed, opts.request_timeout, phase.as_ref())
                .await
        };
        bound_handshake(opts.handshake_timeout, &phase, fut).await
    }
}
