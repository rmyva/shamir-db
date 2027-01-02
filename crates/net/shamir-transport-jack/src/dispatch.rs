//! Injected key, gate, and dispatcher traits for the listener.

use std::fmt;
use std::future::Future;
use std::net::IpAddr;
use std::pin::Pin;
use std::sync::Arc;

/// One registered public signing key and its caller name.
#[derive(Clone, PartialEq, Eq)]
pub struct JackKey {
    /// SDK key identifier.
    pub key_id: String,
    /// Raw Ed25519 public key bytes.
    pub public_key: [u8; 32],
    /// Database user name associated with the key.
    pub user_name: String,
}

/// Names nobody: the key id and the user name stay out of logs.
impl fmt::Debug for JackKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("JackKey").finish_non_exhaustive()
    }
}

/// Read-only synchronous key lookup, suitable for the SDK StateStore adapter.
pub trait JackKeyStore: Send + Sync {
    /// Finds an enrolled key by mcp-jack key id. Keep inactive enrolled records available here so
    /// the transport can verify their signatures before refusing them.
    fn lookup(&self, key_id: &str) -> Option<JackKey>;

    /// Whether a known key remains active in the authoritative directory.
    fn is_active(&self, _key_id: &str) -> bool {
        true
    }

    /// Called after the body signature verifies for a known inactive key.
    fn inactive_key_verified(&self, _key_id: &str, _user_name: &str, _peer: IpAddr) {}
}

/// Connection gate called before reading any bytes from the socket.
pub trait JackConnectionGate: Send + Sync {
    /// Admits a peer IP and returns a lifetime token, or refuses the socket.
    fn admit(&self, peer: IpAddr) -> Option<Box<dyn Send + 'static>>;
}

/// Injected application services required to start a listener.
pub struct JackServeDeps {
    /// Read-only key lookup.
    pub keys: Arc<dyn JackKeyStore>,
    /// Dispatches raw named request data under the verified key id.
    pub dispatcher: Arc<dyn JackDispatcher>,
    /// Admits connections before request bytes are read.
    pub gate: Arc<dyn JackConnectionGate>,
}

/// Dispatch failures are returned as transport errors, not DbResponse refusals.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum JackDispatchError {
    /// A transport-level dispatch failure.
    #[error("jack request dispatch failed")]
    Internal,
    /// Request identity is not authorized for this operation.
    #[error("jack operation is not permitted")]
    Forbidden,
}

/// Learns whether the caller got a reply. The listener calls [`Self::delivered`] or drops the
/// receipt without the call, so a lost reply is handled in `Drop`. Both happen on the task of the
/// connection when it ends and must not block.
///
/// *Delivered* means that all of these hold:
///
/// 1. the connection carried this reply, not an error in its place;
/// 2. the peer had not ended its side when the reply was about to be written. A client that gives
///    up closes its socket, and the operating system would still take the bytes for it. A peer
///    that ends only its sending side looks the same: it gets its reply, which counts as lost;
/// 3. every byte of the reply was handed to the operating system.
///
/// It does not mean that the peer read the reply. One that vanishes without closing, or closes
/// while the reply is on its way, still counts as reached.
pub trait JackReceipt: Send {
    /// The reply was delivered.
    fn delivered(self: Box<Self>);
}

/// Opaque exact JSON returned by the database handler.
pub struct JackReply {
    /// Complete raw DbResponse JSON object.
    pub json: Vec<u8>,
    /// Told what became of the reply, for a dispatcher that has to know.
    pub receipt: Option<Box<dyn JackReceipt>>,
}

/// Shows the size only: the reply is data of the database.
impl fmt::Debug for JackReply {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("JackReply")
            .field("bytes", &self.json.len())
            .finish_non_exhaustive()
    }
}

/// Future returned by the injected verified-call dispatcher.
pub type JackDispatchFuture<'a> =
    Pin<Box<dyn Future<Output = Result<JackReply, JackDispatchError>> + Send + 'a>>;

/// Dispatches raw tool arguments under a signature-verified caller key id.
pub trait JackDispatcher: Send + Sync {
    /// Receives exact `tools/call.params.arguments` JSON bytes and returns raw structured reply JSON.
    /// `peer` is the address the connection came from.
    ///
    /// # Cancellation
    ///
    /// The listener keeps polling the future when the peer goes away: the request then runs to
    /// its end and only the reply is lost, which [`JackReply::receipt`] tells. It drops the
    /// future, at whatever `.await` it stands, in three cases:
    ///
    /// 1. `dispatch_timeout` is over; the caller is told that the outcome is unknown;
    /// 2. the listener shuts down and `connection_drain_timeout` is over;
    /// 3. the future of [`serve`] itself is dropped.
    ///
    /// Work that must not stop halfway belongs into a task that the implementation owns and
    /// ends at its own shutdown. The listener starts none, so none can outlive it.
    ///
    /// [`serve`]: crate::serve
    fn dispatch<'a>(
        &'a self,
        verified_key_id: &'a str,
        peer: IpAddr,
        arguments: &'a [u8],
    ) -> JackDispatchFuture<'a>;
}
