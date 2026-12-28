//! Connection admission, session verification and operation dispatch traits
//! for the REST transport.

use std::any::Any;
use std::future::Future;
use std::net::IpAddr;
use std::pin::Pin;
use std::sync::Arc;

use shamir_connect::common::credential::HolderProof;
use shamir_connect::common::handle::SessionHandle;
use shamir_connect::server::family::cell::AdmissionPermit;
use shamir_connect::server::rest_nonce::nonce::RestNonce;
use shamir_connect::server::session::Session;

/// Opaque resource released when dropped.
pub type RestHeld = Box<dyn Any + Send>;

/// Decides whether an accepted socket is served, before the TLS handshake.
pub trait RestConnectionGate: Send + Sync {
    /// The connection slots of `peer`, held for the life of the connection;
    /// `None` closes the socket.
    fn admit(&self, peer: IpAddr) -> Option<RestHeld>;
}

/// Session verification failure reasons (always generic on the wire).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum RestVerifyError {
    /// Session handle, proof or nonce failed verification.
    #[error("rest session verification failed")]
    Unauthorized,
    /// The session's request rate is exhausted.
    #[error("rest session rate limit reached")]
    RateLimited,
    /// The session's in-flight capacity is exhausted.
    #[error("rest verifier capacity reached")]
    Capacity,
    /// The verifier cannot currently process requests.
    #[error("rest verifier unavailable")]
    Unavailable,
}

/// Operations that are intentionally unavailable over REST.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum RestUnsupportedOperation {
    /// Transactions are TCP-only.
    #[error("transactions are not available over REST")]
    Transaction,
    /// Cursors are TCP-only.
    #[error("cursors are not available over REST")]
    Cursor,
    /// Subscriptions are TCP-only.
    #[error("subscriptions are not available over REST")]
    Subscription,
    /// Replication is TCP-only.
    #[error("replication is not available over REST")]
    Replication,
    /// Credential, user and session administration is TCP-only.
    #[error("credential administration is not available over REST")]
    CredentialAdministration,
    /// An operation kind this build does not know (`DbRequest` is
    ///
    /// `#[non_exhaustive]`); refused rather than silently admitted.
    #[error("operation is not available over REST")]
    Unknown,
}

/// Dispatch failure reasons.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum RestDispatchError {
    /// The requested operation is not available over REST.
    #[error("operation is not available over REST: {0}")]
    Unsupported(RestUnsupportedOperation),
    /// The request body was rejected as malformed.
    #[error("invalid REST request body")]
    InvalidRequest,
    /// The operation failed internally.
    #[error("REST dispatch failed")]
    Internal,
}

/// A framing-checked request head; no body byte has been read yet.
#[derive(Clone, PartialEq, Eq)]
pub struct RestRequestHead {
    /// Decoded session handle from the `Authorization` header.
    pub handle: SessionHandle,
    /// Decoded one-use nonce from the `x-shamir-rest-nonce` header.
    pub nonce: RestNonce,
    /// Decoded holder proof from the `x-shamir-proof` header.
    pub proof: HolderProof,
    /// Client request identifier from the `x-shamir-request-id` header.
    pub request_id: u32,
    /// HTTP method of the request.
    pub method: String,
    /// Request target path of the request.
    pub path: String,
    /// Authority this server is configured for.
    pub authority: String,
    /// REST session audience derived from the authority.
    pub audience: String,
    /// Request `Content-Type` value.
    pub content_type: String,
    /// Declared request body length in bytes.
    pub body_len: usize,
}

impl core::fmt::Debug for RestRequestHead {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("RestRequestHead")
            .field("handle", &"<REDACTED>")
            .field("nonce", &"<REDACTED>")
            .field("proof", &"<REDACTED>")
            .field("request_id", &self.request_id)
            .field("method", &self.method)
            .field("path", &self.path)
            .field("authority", &self.authority)
            .field("audience", &self.audience)
            .field("content_type", &self.content_type)
            .field("body_len", &self.body_len)
            .finish()
    }
}

/// A verified request: the session it runs as and the in-flight slot it holds.
pub struct VerifiedRestSession {
    /// The family's session row, shared with its stream connections.
    pub session: Arc<Session>,
    /// Family admission slot, held until the response is written.
    pub admission: AdmissionPermit,
}

impl core::fmt::Debug for VerifiedRestSession {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("VerifiedRestSession(<REDACTED>)")
    }
}

/// A numeric reply and whatever must live until it is written.
pub struct RestReply {
    /// Numeric reply bytes.
    pub body: Vec<u8>,
    /// Released after the response is written.
    pub retain: Option<RestHeld>,
}

impl RestReply {
    /// A reply that retains nothing.
    pub fn new(body: Vec<u8>) -> Self {
        Self { body, retain: None }
    }
}

/// An admitted request waiting for its body.
pub trait RestPendingRequest: Send {
    /// Verify the proof over the transmitted body, spend the request budget
    /// and consume the nonce against the still-live session generation.
    fn verify(
        self: Box<Self>,
        body_sha256: [u8; 32],
        now_ns: u64,
    ) -> Result<VerifiedRestSession, RestVerifyError>;
}

/// Verifies session handle, proof transcript and one-use nonce.
pub trait RestSessionVerifier: Send + Sync {
    /// Header and admission checks, before the body is read: the handle names
    /// a live REST session, the nonce is outstanding and the session has a
    /// free in-flight slot. Nothing is proven yet, so this must not count as
    /// activity or spend the session's request budget.
    fn admit(
        &self,
        head: RestRequestHead,
        now_ns: u64,
    ) -> Result<Box<dyn RestPendingRequest>, RestVerifyError>;

    /// Reserve the request body's bytes from the shared ingress budget
    /// BEFORE any body byte is read (CR #2597: HTTP obeys the same budget
    /// as the stream transports). `handle` resolves the account whose
    /// share is charged; `body_len` is the head's declared length. `None`
    /// refuses the request with 503; the reservation is released when the
    /// dispatch returns (the body is fully read by then), before the
    /// response goes to the socket. A `Some` holding an empty token accepts an
    /// uncharged (small) body. Default: no byte budget, every body is
    /// accepted uncharged.
    fn admit_body(&self, handle: &SessionHandle, body_len: usize) -> Option<RestHeld> {
        let _ = (handle, body_len);
        Some(Box::new(()))
    }
}

/// Future produced by [`RestDispatcher::dispatch`].
pub type RestDispatchFuture<'a> =
    Pin<Box<dyn Future<Output = Result<RestReply, RestDispatchError>> + Send + 'a>>;

/// Dispatches authenticated numeric requests.
pub trait RestDispatcher: Send + Sync {
    /// Dispatch the unchanged numeric request body and return numeric reply
    /// bytes.
    fn dispatch<'a>(
        &'a self,
        session: &'a VerifiedRestSession,
        request_id: u32,
        body: &'a [u8],
    ) -> RestDispatchFuture<'a>;
}
