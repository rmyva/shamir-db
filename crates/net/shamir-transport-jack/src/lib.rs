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
//! | `Jack-Auth` missing, repeated or malformed, or a time more than 30 seconds off | 401 unsigned | `Unauthenticated` | `AuthenticationRefused(reason)` | no |
//! | Unknown or inactive key after its bounded body is received, or the shared rejected-body quota is full | 401 unsigned | `Unauthenticated` | `AuthenticationRefused(UnknownKey)` | no |
//! | Body over `max_body_bytes`, declared or sent in chunks | 413 unsigned | `Protocol` | `BodyLimit` | no |
//! | No room in `max_buffered_bytes`, or in the share of the host | 503 unsigned | `Protocol` | `BufferLimit`, `AddressBufferLimit` | no |
//! | Body not complete in `body_timeout`, or silent for `head_timeout` | 408 unsigned | `Protocol` | `Timeout(Body)` | no |
//! | Body framing broken, or a request target that names a host | 400 unsigned | `Protocol` | `RequestRefused` | no |
//! | `max_requests` verifications in progress | 503 unsigned | `Protocol` | `RequestLimit` | no |
//! | Signature refused, nonce replayed | 401 unsigned | `Unauthenticated` | `AuthenticationRefused(reason)` | no |
//! | Nonce store full, or signed too early after a start (below) | 503 unsigned | `Protocol` | `AuthenticationRefused(Unavailable)` | no |
//! | Plain request in `required` mode | 403 signed | `Http` `encryption_required` | `AuthenticationRefused(EncryptionRequired)` | no |
//! | Encrypted session unknown, as after a restart | 409 signed | none: opens a session and sends again | `AuthenticationRefused(EncryptionSession)` | no |
//! | Envelope does not decrypt | 400 signed | `Http` `decryption_failed` | `AuthenticationRefused(Decryption)` | no |
//! | No room for another encrypted session | 429 signed | `Protocol` `session_limit_exceeded` | `AuthenticationRefused(SessionLimit)` | no |
//! | Arguments of `jack.session.open` refused | 400 signed | `Protocol` `invalid_params` | `RequestRefused` | no |
//! | Body is no JSON-RPC object | 400 signed | `Http` `invalid_request` | `RequestRefused` | no |
//! | A `jack.*` tool other than `jack.whoami` | 403 signed | `Http` `operation_denied` | `RequestRefused` | no |
//! | Unsupported `MCP-Protocol-Version` | 400 signed, `-32022` with the supported versions | `Rpc`; `ClientEra::Auto` runs the handshake | `RequestRefused` | no |
//! | `notifications/*` without an id | 202 signed | success | `Served` | no |
//! | Any other method without an id or with `null`, or an id over 128 bytes | 200 signed, `-32600` | `Rpc` | `RequestRefused` | no |
//! | Unknown method | 200 signed, `-32601` | `Rpc` | `RequestRefused` | no |
//! | Unknown tool, or `arguments` that are no object | 200 signed, `-32602` | `Rpc` | `RequestRefused` | no |
//! | The key has `max_requests_per_key` requests in dispatch | 200 signed, `-32000` "… request was not executed" | `Rpc` | `KeyRequestLimit` | no |
//! | Reply | 200 signed, `structuredContent` | the reply | `Served` | yes |
//! | [`JackDispatchError::Forbidden`] | 200 signed, `isError` | `Tool` | `RequestRefused` | yes, not run |
//! | [`JackDispatchError::Internal`] | 200 signed, `-32603` "Request failed; outcome unknown" | `Rpc` | `DispatchFailed` | yes, outcome unknown |
//! | Reply is no JSON object | 200 signed, `-32603` "Invalid dispatcher reply; request was executed" | `Rpc` | `InvalidDispatcherReply` | yes, executed |
//! | Reply over `max_response_bytes` | 200 signed, `-32603` "Reply limit exceeded; request was executed" | `Rpc` | `ReplyLimit` | yes, executed |
//! | Dispatch not complete in time | 200 signed, `-32603` "Request timed out; outcome unknown …" | `Rpc` | `Timeout(Dispatch)` | yes, outcome unknown |
//! | Reply not written in time | cut | `Client` | `Timeout(Write)` | yes, reply lost |
//! | Shutdown before the dispatch, and the drain is over | cut | `Client` | `Cancellation` | no |
//! | Dispatched, then the connection broke, the drain of a shutdown was over, or the dispatcher panicked | cut | `Client` | `DispatchCut` | yes, outcome unknown |
//!
//! Every connection carries one request. Only an unknown or revoked key with no
//! rejected-body budget available is refused before the body; other unknown or
//! revoked keys use the same bounded body read as a known key. An answer that
//! needs only the head is sent before the body is read. The listener then ends
//! its own side and discards at most 64 KiB for at most one second, so that a
//! peer that is still sending can read the answer; one that sends more can see
//! a reset connection instead of the status.
//!
//! A peer that goes away does not end a dispatch: the request runs to its end,
//! only the reply is lost. The dispatcher learns it from [`JackReceipt`], which
//! says what "delivered" means. The event does not always tell: the operating
//! system can take a reply for a peer that is gone, and then it is `Served`.
//! See [`JackDispatcher::dispatch`] for the cases in which its future is
//! dropped.
//!
//! Events without a row: `IoError` is a failed `accept`, or a connection that
//! broke before the dispatch, and `Served` also ends a connection that closed
//! without a request. Two backstops stay behind the deadlines of the table: an
//! unsigned 504 ten seconds after the dispatch deadline, reported as
//! `Timeout(Dispatch)`, and `Timeout(Connection)` for the sum of all deadlines.
//!
//! `initialize` agrees on the protocol version the client asks for when it is
//! `2025-11-25` or `2025-06-18`, and otherwise answers `2025-11-25`. Older
//! versions have no `structuredContent`. A request without the header
//! `MCP-Protocol-Version` is served, because the SDK sends it only after a
//! handshake.
//!
//! # Memory
//!
//! Before a signature is checked, active bodies charge their payload bytes; rejected bodies with
//! exact lengths reserve those bytes before `100-continue`, with a one-byte minimum even at zero.
//! A rejected body without an exact length reserves `min(max_body_bytes, 4 MiB, 64 KiB)` up front
//! and charges each capacity increase before growing the buffer. These are application-accounted
//! quotas, not exact process-memory limits: allocator metadata/rounding, HTTP parser/read buffers,
//! and other transport overhead are excluded. `max_buffered_bytes` and the per-host share bound
//! active payload bytes and rejected buffer-capacity charges. Unknown and inactive keys additionally
//! share a 4 MiB rejected-body budget and one rejected-body slot per host. Fully received rejected
//! bodies are hashed and verified once (unknown keys use a fixed valid dummy public key), then
//! refused with the same 401. After the signature the SDK parses the body into a tree, which takes
//! **up to about 90
//! bytes per byte of the body**: with the
//! default `max_body_bytes` of 1 MiB up to 90 MiB for each runtime worker, with
//! 16 MiB up to 1.4 GiB. Raise the limit only with that in mind. The parse has
//! no `.await`, so no deadline interrupts it.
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
//!
//! # Steps of the clock
//!
//! All of this trusts the clock of the server, and two steps of it matter:
//!
//! 1. The clock jumps ahead and is set back. The SDK keeps the highest time it
//!    has seen, so every request is refused with 401 until the clock is there
//!    again or the process restarts.
//! 2. In `optional` mode the clock is ahead, a plain request runs, the clock is
//!    set back and the process restarts. Whoever has read the loopback
//!    interface holds a copy that is valid once more when the clock comes to
//!    its signing time. `required` mode is not affected.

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
#[cfg(feature = "testsupport")]
#[doc(hidden)]
pub use server::serve_stream;

pub use dispatch::{
    JackConnectionGate, JackDispatchError, JackDispatchFuture, JackDispatcher, JackKey,
    JackKeyStore, JackReceipt, JackReply, JackServeDeps,
};
pub use nonce::BoundedNonceAdmission;
pub use server::{serve, JackServeError};
