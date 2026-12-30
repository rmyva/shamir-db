//! HTTP/1.1 mcp-jack listener, verifier adapters, and JSON-RPC endpoint.

mod connection;
mod endpoint;
mod outcome;
mod sdk_adapters;
mod serve;

#[cfg(test)]
pub(crate) use connection::{serve_connection, write_deadline_channel};
#[cfg(test)]
pub(crate) use serve::{accept_with_retry, serve_at_start};
pub use serve::{serve, JackServeError};
