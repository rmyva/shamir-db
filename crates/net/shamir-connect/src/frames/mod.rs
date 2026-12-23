//! Numeric positional session wire frames.
//!
//! Each session-lifecycle frame is a strict positional MessagePack array
//! whose first element is a numeric frame tag. Layouts are pinned by
//! `test-vectors/session_frames_v1.{json,toml}`.

pub mod activation;
mod codec;
pub mod key_login;
pub mod reconnect;
pub mod session;
#[cfg(test)]
mod tests;
