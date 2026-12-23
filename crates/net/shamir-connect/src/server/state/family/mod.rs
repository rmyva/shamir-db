//! In-memory session family store: handle/generation families, admission,
//! rotation, and holder-proven reconnection.
pub mod cell;
pub mod error;
pub mod reconnect;
mod rest;
pub mod snapshot;
pub mod store;
