//! HTTP/1.1 mcp-jack listener, verifier adapters, and JSON-RPC endpoint.

mod endpoint;
mod outcome;
mod sdk_adapters;
mod serve;

#[cfg(test)]
pub(crate) use serve::accept_with_retry;
pub use serve::{serve, JackServeError};
