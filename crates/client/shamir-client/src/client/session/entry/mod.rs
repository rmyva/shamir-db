//! Login entry points: `native` (TCP+TLS, plain TCP, IPC), `ws` (WebSocket),
//! `quic`.

mod native;
mod quic;
mod ws;

pub(in crate::client) use native::{
    phase_name, session_meta, PHASE_QUIC, PHASE_RECONNECT, PHASE_TCP, PHASE_TLS,
};
pub(in crate::client) use ws::bound_handshake;
