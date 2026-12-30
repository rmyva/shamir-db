//! Bounded mcp-jack transport contracts and listener.
//!
//! The adapter wraps one named-form ShamirDB request in the SDK's signed HTTP
//! protocol. Ordinary database refusals remain `DbResponse` values; the table
//! covers what the transport itself answers, in the order of the checks. An
//! event is [`JackServerEvent`], reported once per connection.
//!
//! "Client" is what the `mcp-jack` SDK gives to its caller. It trusts signed
//! answers only: every unsigned 401 is `Unauthenticated`, every other unsigned
//! answer is `Protocol` with the code `missing_auth` and the status 0, and a
//! connection closed without an answer is `Client`.
//!
//! | Condition | HTTP | Client | Event | Dispatched |
//! |---|---|---|---|---|
//! | Connection gate, connection limit or a quota of the host | closed | `Client` | `GateRefused`, `ConnectionLimit`, `AddressActiveLimit`, `AddressRateLimit` | no |
//! | Head not complete in time | closed | `Client` | `Timeout(Head)` | no |
//! | Head over `max_head_bytes` | 431 unsigned | `Protocol` | `HeadLimit` | no |
//! | Malformed HTTP | 400 unsigned | `Protocol` | `RequestRefused` | no |
//! | Method other than `POST` | 405 unsigned | `Protocol` | `RequestRefused` | no |
//! | `Jack-Auth` missing or repeated | 401 unsigned | `Unauthenticated` | `AuthenticationRefused(Missing)`, `(Malformed)` | no |
//! | Body over `max_body_bytes`, declared or sent in chunks | 413 unsigned | `Protocol` | `BodyLimit` | no |
//! | No room in `max_buffered_bytes` | 503 unsigned | `Protocol` | `BufferLimit` | no |
//! | Body not complete in time | 408 unsigned | `Protocol` | `Timeout(Body)` | no |
//! | Body framing broken | 400 unsigned | `Protocol` | `RequestRefused` | no |
//! | `max_requests` verifications in progress | 503 unsigned | `Protocol` | `RequestLimit` | no |
//! | Key, time or signature refused, nonce replayed | 401 unsigned | `Unauthenticated` | `AuthenticationRefused(reason)` | no |
//! | Nonce store full, or signed too early after a start (below) | 503 unsigned | `Protocol` | `AuthenticationRefused(Unavailable)` | no |
//! | Plain request in `required` mode | 403 signed | `Http` `encryption_required` | `AuthenticationRefused(EncryptionRequired)` | no |
//! | Encrypted session unknown, as after a restart | 409 signed | none: opens a session and sends again | `AuthenticationRefused(EncryptionSession)` | no |
//! | Body is no JSON-RPC object | 400 signed | `Http` `invalid_request` | `RequestRefused` | no |
//! | A `jack.*` tool other than `jack.whoami` | 403 signed | `Http` `operation_denied` | `RequestRefused` | no |
//! | Unsupported `MCP-Protocol-Version` | 400 signed, `-32022` with the supported versions | `Rpc`; `ClientEra::Auto` runs the handshake | `RequestRefused` | no |
//! | `notifications/*` without an id | 202 signed | success | `Served` | no |
//! | Any other method without an id or with `null`, or an id over 128 bytes | 200 signed, `-32600` | `Rpc` | `RequestRefused` | no |
//! | Unknown method | 200 signed, `-32601` | `Rpc` | `RequestRefused` | no |
//! | Unknown tool, or `arguments` that are no object | 200 signed, `-32602` | `Rpc` | `RequestRefused` | no |
//! | Reply | 200 signed, `structuredContent` | the reply | `Served` | yes |
//! | [`JackDispatchError::Forbidden`] | 200 signed, `isError` | `Tool` | `RequestRefused` | yes, not run |
//! | [`JackDispatchError::Internal`] | 200 signed, `-32603` "Request failed; outcome unknown" | `Rpc` | `DispatchFailed` | yes, outcome unknown |
//! | Reply is no JSON object | 200 signed, `-32603` "Invalid dispatcher reply; request was executed" | `Rpc` | `InvalidDispatcherReply` | yes, executed |
//! | Reply over `max_response_bytes` | 200 signed, `-32603` "Reply limit exceeded; request was executed" | `Rpc` | `ReplyLimit` | yes, executed |
//! | Dispatch not complete in time | 200 signed, `-32603` "Request timed out; outcome unknown …" | `Rpc` | `Timeout(Dispatch)` | yes, outcome unknown |
//! | Reply not written in time | cut | `Client` | `Timeout(Write)` | yes, reply lost |
//! | Shutdown, and the request outlives `connection_drain_timeout` | cut | `Client` | `Cancellation` | yes, outcome unknown |
//!
//! Every connection carries one request. An answer that needs only the head
//! is sent before the body is read, and the connection is closed after it. A
//! peer that is still sending its body can therefore see a reset connection
//! instead of the status.
//!
//! Events without a row: `IoError` is a failed `accept` or a broken connection,
//! and `Served` also ends a connection that closed without a request. Two
//! backstops stay behind the deadlines of the table: an unsigned 504 one second
//! after the dispatch deadline, reported as `Timeout(Dispatch)`, and
//! `Timeout(Connection)` for the sum of all deadlines.
//!
//! `initialize` agrees on the protocol version the client asks for when it is
//! `2025-11-25` or `2025-06-18`, and otherwise answers `2025-11-25`. Older
//! versions have no `structuredContent`. A request without the header
//! `MCP-Protocol-Version` is served, because the SDK sends it only after a
//! handshake.
//!
//! # After a start
//!
//! Nonces are kept in memory, so a listener refuses every request that a
//! process before it may have executed. In `required` mode that is what was
//! signed before the start: encrypted sessions end with the process. In
//! `optional` mode a plain request signed by a clock that is ahead by up to the
//! signature window of 30 seconds may have run as well, so **plain requests are
//! refused for the first 30 seconds after a start**, by their signing time and
//! rounded up to the next full second. The nonce admission of the SDK does not
//! say whether a request was encrypted, therefore `optional` mode refuses
//! encrypted requests of that time too.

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
#[cfg(feature = "testsupport")]
#[doc(hidden)]
pub use mcp_jack;

pub use dispatch::{
    JackConnectionGate, JackDispatchError, JackDispatchFuture, JackDispatcher, JackKey,
    JackKeyStore, JackReply, JackServeDeps,
};
pub use nonce::BoundedNonceAdmission;
pub use server::{serve, JackServeError};
