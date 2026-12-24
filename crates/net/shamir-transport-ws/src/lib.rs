//! WebSocket transport binding for shamir-connect (spec TRANSPORT_WS).
//!
//! Two endpoint modes per spec TRANSPORT_WS §2:
//!
//! 1. **Native WSS** (`/shamir/v1`, `binding_mode = 0x01`): TLS 1.3 with
//!    exporter-based channel binding. Used by native clients (Rust, Go,
//!    Python) that can access the TLS exporter.
//!
//! 2. **Browser WSS** (`/shamir/v1/browser`, `binding_mode = 0x02`):
//!    TLS 1.3 without exporter (browser JS can't access it). Channel
//!    binding falls back to a 32-byte zero placeholder; the protocol
//!    accepts this as a strictly weaker binding mode (anti-downgrade
//!    matrix in spec §6.4 prevents resumption from upgrading binding
//!    strength). MUST validate the `Origin` header per spec §9.
//!
//! ## Frame format
//!
//! Each WebSocket BINARY message carries one length-prefixed
//! shamir-transport-tcp-style frame: `[u32_be length][payload]`. We reuse
//! the framing crate's encoder/decoder via [`ws_send`]/[`ws_recv`] adapters
//! that operate on a `WebSocketStream`'s message boundary.

pub mod browser;
pub mod framing;
pub mod listener;
pub mod server;
pub mod tls_exporter;

pub use browser::{validate_origin, BrowserOriginPolicy, OriginRejected};
pub use framing::{
    is_matched_heartbeat_pong, ws_recv, ws_recv_into, ws_recv_into_stream,
    ws_recv_into_stream_observing, ws_recv_raw_into_stream_observing, ws_send, ws_send_sink,
    ws_send_sink_prereserved, ws_send_sink_raw, HeartbeatState, WsFrameError,
};
pub use listener::{bind_validated, validate_addr, WsBindError, WsListenerProfile};
pub use server::{
    accept_browser_ws, accept_browser_ws_with_origin, accept_native_ws, PreAuthGate,
    PreAuthLimited, WsAcceptError, BROWSER_WS_PATH, MAX_PRE_AUTH_BYTES, NATIVE_WS_PATH,
};
pub use tls_exporter::extract_tls_exporter_from_stream;

#[cfg(test)]
mod tests;
