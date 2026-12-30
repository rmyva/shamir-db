//! Injected key, gate, and dispatcher traits for the listener.

use std::future::Future;
use std::net::IpAddr;
use std::pin::Pin;
use std::sync::Arc;

/// One registered public signing key and its caller name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JackKey {
    /// SDK key identifier.
    pub key_id: String,
    /// Raw Ed25519 public key bytes.
    pub public_key: [u8; 32],
    /// Database user name associated with the key.
    pub user_name: String,
}

/// Read-only synchronous key lookup, suitable for the SDK StateStore adapter.
pub trait JackKeyStore: Send + Sync {
    /// Finds a current key entry by mcp-jack key id.
    fn lookup(&self, key_id: &str) -> Option<JackKey>;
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

/// Opaque exact JSON returned by the database handler.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JackReply {
    /// Complete raw DbResponse JSON object.
    pub json: Vec<u8>,
}

/// Future returned by the injected verified-call dispatcher.
pub type JackDispatchFuture<'a> =
    Pin<Box<dyn Future<Output = Result<JackReply, JackDispatchError>> + Send + 'a>>;

/// Dispatches raw tool arguments under a signature-verified caller key id.
pub trait JackDispatcher: Send + Sync {
    /// Receives exact `tools/call.params.arguments` JSON bytes and returns raw structured reply JSON.
    fn dispatch<'a>(
        &'a self,
        verified_key_id: &'a str,
        arguments: &'a [u8],
    ) -> JackDispatchFuture<'a>;
}
