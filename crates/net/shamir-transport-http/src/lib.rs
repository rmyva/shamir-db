//! Session-authenticated HTTPS REST transport for ShamirDB.
//!
//! Serves two fixed routes over TLS 1.3 (`http/1.1` ALPN):
//! an unauthenticated `ping` liveness endpoint and a
//! stateless `request` endpoint guarded by session handle,
//! holder proof and one-use nonce headers.
//!
//! The crate is transport-only: session verification and operation dispatch
//! are injected via the `RestSessionVerifier` and
//! `RestDispatcher` traits.

#![forbid(unsafe_code)]

mod config;
mod dispatch;
mod framing;
mod route;
mod server;

#[cfg(test)]
mod tests;

pub use config::{RestConfigError, RestLimits, RestServerConfig};
pub use dispatch::{
    RestConnectionGate, RestDispatchError, RestDispatchFuture, RestDispatcher, RestHeld,
    RestPendingRequest, RestReply, RestRequestHead, RestSessionVerifier, RestUnsupportedOperation,
    RestVerifyError, VerifiedRestSession,
};
#[cfg(feature = "testsupport")]
#[doc(hidden)]
pub use framing::testsupport;
pub use framing::{HeadParseError, RequestHead};
pub use route::{resolve_route, Route, RouteError};
pub use server::{serve, tls13_http_config, RestServeError};
