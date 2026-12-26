use std::sync::Arc;
use std::time::Duration;

use napi::bindgen_prelude::*;
use napi_derive::napi;

use shamir_client as core;

use super::ShamirClient;
use crate::connect_variants::{
    self, ReconnectLocalOptions, ReconnectOptions, ReconnectPlainOptions,
    ReconnectWsBrowserOptions, Source,
};

/// What `client.reconnectState()` exports: the session secrets stay in native
/// memory and nothing here prints them. It resumes its session once; a used or
/// older state, and any state after logout, is refused.
#[napi]
pub struct ReconnectState {
    pub(crate) inner: Arc<core::ReconnectState>,
    pub(crate) request_timeout: Option<Duration>,
}

#[napi]
impl ReconnectState {
    /// Resume the session on a new TLS connection.
    #[napi]
    pub fn reconnect<'env>(
        &self,
        env: &'env Env,
        opts: ReconnectOptions,
    ) -> Result<PromiseRaw<'env, ShamirClient>> {
        connect_variants::reconnect(env, Source::State(self), opts)
    }

    /// Same as `reconnect` over the native WebSocket listener.
    #[napi]
    pub fn reconnect_ws<'env>(
        &self,
        env: &'env Env,
        opts: ReconnectOptions,
    ) -> Result<PromiseRaw<'env, ShamirClient>> {
        connect_variants::reconnect_ws(env, Source::State(self), opts)
    }

    /// Same as `reconnect` over a QUIC listener.
    #[napi]
    pub fn reconnect_quic<'env>(
        &self,
        env: &'env Env,
        opts: ReconnectOptions,
    ) -> Result<PromiseRaw<'env, ShamirClient>> {
        connect_variants::reconnect_quic(env, Source::State(self), opts)
    }

    /// Same as `reconnect` over plain loopback TCP.
    #[napi]
    pub fn reconnect_plain<'env>(
        &self,
        env: &'env Env,
        opts: ReconnectPlainOptions,
    ) -> Result<PromiseRaw<'env, ShamirClient>> {
        connect_variants::reconnect_plain(env, Source::State(self), opts)
    }

    /// Same as `reconnect` over local IPC.
    #[napi]
    pub fn reconnect_local<'env>(
        &self,
        env: &'env Env,
        opts: ReconnectLocalOptions,
    ) -> Result<PromiseRaw<'env, ShamirClient>> {
        connect_variants::reconnect_local(env, Source::State(self), opts)
    }

    /// Resume a browser-profile session on a new WebSocket connection.
    #[napi]
    pub fn reconnect_ws_browser<'env>(
        &self,
        env: &'env Env,
        opts: ReconnectWsBrowserOptions,
    ) -> Result<PromiseRaw<'env, ShamirClient>> {
        connect_variants::reconnect_ws_browser(env, Source::State(self), opts)
    }
}

#[napi]
impl ShamirClient {
    /// Export what a reconnect needs; `close` then leaves the session to it.
    #[napi]
    pub fn reconnect_state(&self) -> Result<ReconnectState> {
        let closed = || Error::from_reason("client closed");
        if *self.shutdown.borrow() {
            return Err(closed());
        }
        // Only closing takes the write lock.
        let guard = self.inner.try_read().map_err(|_| closed())?;
        let client = guard.as_ref().ok_or_else(closed)?;
        Ok(ReconnectState {
            inner: Arc::new(client.reconnect_state()),
            request_timeout: self.configured_timeout(),
        })
    }
}
