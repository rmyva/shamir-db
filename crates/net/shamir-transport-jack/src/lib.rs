//! Bounded mcp-jack transport contracts and listener.
//!
//! The adapter wraps one named-form ShamirDB request in the SDK's signed HTTP
//! protocol. Ordinary database refusals remain `DbResponse` values; transport
//! outcomes below cover failures before, during, and after dispatch.
//!
//! | Condition | HTTP/client result | Observer event | Dispatch |
//! |---|---|---|---|
//! | Successful wrapped reply | Signed HTTP 200; structured content | `Served` | Once |
//! | Non-POST / missing or repeated `Jack-Auth` | HTTP 405 / 401 | `RequestRefused` / `AuthenticationRefused(Missing or Malformed)` | Never |
//! | Declared body over `max_body_bytes` / shared buffer exhausted | HTTP 413 / 503 | `BodyLimit` / `BufferLimit` | Never |
//! | Invalid dispatcher reply / dispatcher failure | Signed HTTP 200 JSON-RPC `-32603`; invalid reply was executed, failure outcome is unknown | `InvalidDispatcherReply` / `DispatchFailed` | Executed / Unknown |
//! | Authentication or replay refused; pre-start signature refused | HTTP 401 / 503 for unavailable nonce admission | `AuthenticationRefused(reason)` | Never |
//! | Verification capacity / request-head cap | HTTP 503 / parser refusal | `RequestLimit` / `HeadLimit` | Never |
//! | Oversized reply / dispatch deadline | Signed HTTP 200 JSON-RPC `-32603`; timeout outcome may be unknown | `ReplyLimit` / `Timeout(Dispatch)` | Executed / Maybe |
//!
//! Initialization accepts protocol versions `2025-11-25` and `2025-06-18`.
//! A missing JSON-RPC id is accepted with HTTP 202 only for `notifications/*`;
//! all other id-less methods are invalid requests. Pre-start signatures are
//! refused; optional encryption also refuses plaintext requests for the first
//! 30 seconds because the transport cannot identify their encryption mode.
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
