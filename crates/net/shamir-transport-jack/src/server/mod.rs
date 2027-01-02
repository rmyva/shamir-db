//! HTTP/1.1 mcp-jack listener, verifier adapters, and JSON-RPC endpoint.

mod connection;
mod endpoint;
mod outcome;
mod request;
mod sdk_adapters;
mod serve;

#[cfg(test)]
pub(crate) use connection::serve_connection;
#[cfg(test)]
pub(crate) use outcome::OutcomeGuard;
#[cfg(test)]
pub(crate) use request::{collect_body, RequestHandler};
#[cfg(feature = "testsupport")]
pub use serve::serve_stream;
#[cfg(test)]
pub(crate) use serve::{accept_with_retry, request_handler, serve_from};
pub use serve::{serve, JackServeError};
