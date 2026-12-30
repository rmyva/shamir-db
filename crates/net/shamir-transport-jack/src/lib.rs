//! Bounded mcp-jack transport contracts and listener.
//!
//! The adapter wraps one named-form ShamirDB request in the SDK's signed HTTP
//! protocol. Ordinary database refusals remain `DbResponse` values; transport
//! outcomes below cover failures before, during, and after dispatch.
//!
//! | Condition | HTTP/client result | Observer event | Dispatch |
//! |---|---|---|---|
//! | Accepted request and successful wrapped reply | Signed HTTP 200; structured content | `Served` | Once |
//! | Authentication refused by the SDK | SDK HTTP refusal; unsigned 401 surfaces as `Unauthenticated` | `AuthenticationRefused(reason)` | Never |
//! | Replay refused | HTTP 401; `Unauthenticated` | `AuthenticationRefused(Replay)` | Never |
//! | Verification capacity reached | HTTP 503; unsigned response surfaces as `Protocol(missing_auth)` with status 0 | `RequestLimit` | Never |
//! | Full nonce store | HTTP 503; unsigned response surfaces as `Protocol(missing_auth)` with status 0 | `AuthenticationRefused(Unavailable)` | Never |
//! | Pre-start nonce refused | HTTP 503; unsigned response surfaces as `Protocol(missing_auth)` with status 0 | `AuthenticationRefused(Unavailable)` | Never |
//! | HTTP request head or body exceeds its configured bound | HTTP parser refusal or HTTP 413 | `HeadLimit` or `BodyLimit` | Never |
//! | Wrapped reply exceeds its configured bound | Signed HTTP 200 JSON-RPC `-32603`, “Reply limit exceeded; request was executed” | `ReplyLimit` | Once |
//! | Dispatch deadline expires | Signed HTTP 200 JSON-RPC `-32603`; outcome may be unknown | `Timeout(Dispatch)` | Once, possibly incomplete |
//!
//! Limits and event meanings are public so callers can distinguish an
//! unexecuted refusal from a request that ran but could not return its reply.

#![forbid(unsafe_code)]

mod admission;
mod config;
mod dispatch;
mod nonce;
mod server;

#[cfg(test)]
mod tests;

pub use config::{
    JackAuthenticationRefusal, JackConfigError, JackEncryption, JackLimits, JackServerConfig,
    JackServerEvent, JackServerObserver, JackTimeoutPhase,
};
pub use dispatch::{
    JackConnectionGate, JackDispatchError, JackDispatchFuture, JackDispatcher, JackKey,
    JackKeyStore, JackReply, JackServeDeps,
};
pub use nonce::BoundedNonceAdmission;
pub use server::{serve, JackServeError};
