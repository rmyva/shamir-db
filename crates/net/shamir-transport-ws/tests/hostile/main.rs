//! Hostile-input suite for the WebSocket transport (task #2147). Seeds come
//! only from the crate's own encoders and tungstenite's public frame and
//! client-request encoders; every case asserts its outcome.

pub mod alloc;
pub mod cases;
pub mod framing_hostile;
pub mod handshake_hostile;
pub mod peer;
pub mod rng;
