//! [`ReconnectState`], what a later reconnect needs of a session, and the
//! reconnect calls of a live [`Client`].

use std::fmt;
#[cfg(test)]
use std::sync::atomic::AtomicU8;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

#[cfg(test)]
use tokio::io::{AsyncRead, AsyncWrite};
use zeroize::Zeroizing;

use shamir_connect::common::credential::HolderSigner;
use shamir_connect::common::handle::HandleDigest;
use shamir_connect::common::wire::RotationInProgressPayload;

use crate::client::session::client::Client;
#[cfg(test)]
use crate::client::session::client::SessionMeta;
use crate::client::session::options::{ReconnectLocalOptions, ReconnectOptions};
#[cfg(test)]
use crate::client::transport::ChannelBinding;
use crate::client::transport::WssTrust;
use crate::error::ClientError;

/// What a later reconnect needs: the session handle and holder key, the
/// server pin and identity ([`Client::reconnect_state`]).
///
/// It lives in memory only, is never printed, and is wiped on drop. It resumes
/// its session once: the server rotates the handle on every reconnect and
/// refuses a used or older state, and any state of an ended session, with
/// [`ClientError::PrimaryLoginRequired`]. After [`Client::logout`] the library
/// refuses it itself.
pub struct ReconnectState {
    pub(super) handle: Zeroizing<[u8; 32]>,
    pub(super) handle_digest: HandleDigest,
    pub(super) generation: u64,
    pub(super) generation_nonce: Zeroizing<[u8; 32]>,
    pub(super) internal_identity: Zeroizing<[u8; 32]>,
    pub(super) holder: Arc<HolderSigner>,
    pub(super) pinned_hash: [u8; 32],
    pub(super) server_identity_version: u64,
    pub(super) origin: Option<String>,
    pub(super) account: Option<String>,
    pub(super) request_timeout: Option<Duration>,
    pub(super) rotation_in_progress: Option<RotationInProgressPayload>,
    pub(super) kdf_upgrade_required: bool,
    pub(super) ended: Arc<AtomicBool>,
}

impl fmt::Debug for ReconnectState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ReconnectState(<REDACTED>)")
    }
}

impl Client {
    /// Export what a reconnect needs, to resume the session after this client
    /// is gone. From here on [`Client::close`] only closes and leaves the
    /// session to the state.
    pub fn reconnect_state(&self) -> ReconnectState {
        self.ends_on_close.store(false, Ordering::Release);
        self.snapshot_state()
    }

    fn snapshot_state(&self) -> ReconnectState {
        ReconnectState {
            handle: self.handle.clone(),
            handle_digest: self.handle_digest,
            generation: self.generation,
            generation_nonce: self.generation_nonce.clone(),
            internal_identity: self.internal_identity.clone(),
            holder: Arc::clone(&self.holder),
            pinned_hash: self.pinned_hash,
            server_identity_version: self.server_identity_version,
            origin: self.origin.clone(),
            account: self.account.clone(),
            request_timeout: self.request_timeout,
            rotation_in_progress: self.rotation_in_progress.clone(),
            kdf_upgrade_required: self.kdf_upgrade_required,
            ended: Arc::clone(&self.ended),
        }
    }

    /// The session lives on in `next`: closing this client does not end it.
    fn handed_over<T>(&self, next: Result<T, ClientError>) -> Result<T, ClientError> {
        if next.is_ok() {
            self.ends_on_close.store(false, Ordering::Release);
        }
        next
    }

    /// Resume this session on a fresh TCP+TLS connection via the reconnect
    /// handshake (challenge/proof, no Argon2id KDF). The session must still be
    /// live server-side; any divergence fails with
    /// [`ClientError::PrimaryLoginRequired`].
    pub async fn reconnect(&self, opts: ReconnectOptions) -> Result<Self, ClientError> {
        let next = self.snapshot_state().reconnect(opts).await;
        self.handed_over(next)
    }

    /// [`Self::reconnect`] over plain loopback TCP; see
    /// [`ReconnectState::reconnect_plain`].
    pub async fn reconnect_plain(&self, opts: ReconnectOptions) -> Result<Self, ClientError> {
        let next = self.snapshot_state().reconnect_plain(opts).await;
        self.handed_over(next)
    }

    /// [`Self::reconnect`] over local IPC.
    pub async fn reconnect_local(&self, opts: ReconnectLocalOptions) -> Result<Self, ClientError> {
        let next = self.snapshot_state().reconnect_local(opts).await;
        self.handed_over(next)
    }

    /// [`Self::reconnect`] over QUIC; see
    /// [`ReconnectState::reconnect_quic`].
    pub async fn reconnect_quic(&self, opts: ReconnectOptions) -> Result<Self, ClientError> {
        let next = self.snapshot_state().reconnect_quic(opts).await;
        self.handed_over(next)
    }

    /// [`Self::reconnect`] over the native WebSocket listener.
    pub async fn reconnect_ws(&self, opts: ReconnectOptions) -> Result<Self, ClientError> {
        let next = self.snapshot_state().reconnect_ws(opts).await;
        self.handed_over(next)
    }

    /// [`Self::reconnect`] of a browser-profile session; see
    /// [`ReconnectState::reconnect_ws_browser`].
    pub async fn reconnect_ws_browser(
        &self,
        opts: ReconnectOptions,
        trust: WssTrust,
    ) -> Result<Self, ClientError> {
        let next = self
            .snapshot_state()
            .reconnect_ws_browser(opts, trust)
            .await;
        self.handed_over(next)
    }

    #[cfg(test)]
    pub(crate) async fn reconnect_exchange<R, W>(
        &self,
        r: &mut R,
        w: &mut W,
        binding: ChannelBinding,
        phase: Option<&AtomicU8>,
    ) -> Result<SessionMeta, ClientError>
    where
        R: AsyncRead + Unpin,
        W: AsyncWrite + Unpin,
    {
        let meta = self.snapshot_state().exchange(r, w, binding, phase).await;
        self.handed_over(meta)
    }
}
