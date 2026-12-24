//! Server side of the WebSocket transport: the accept paths and the bound on
//! bytes from an unauthenticated peer.

mod accept;
mod pre_auth_limit;

#[cfg(test)]
pub(crate) use accept::server_ws_config;
pub use accept::{
    accept_browser_ws, accept_browser_ws_with_origin, accept_native_ws, WsAcceptError,
    BROWSER_WS_PATH, NATIVE_WS_PATH, WS_SUBPROTOCOL,
};
pub use pre_auth_limit::{PreAuthGate, PreAuthLimited, MAX_PRE_AUTH_BYTES};
