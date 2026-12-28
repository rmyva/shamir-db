//! Client session assembly: the [`Client`] type, its connection entry
//! points, the connection option structs and the rid-demux mux (`mux/`).

mod client;
pub(in crate::client) mod entry;
pub(crate) mod mux;
mod options;

#[cfg(test)]
pub(crate) use options::{long_batch_walks, reset_long_batch_walks};
mod resume;

#[cfg(test)]
mod tests;

pub use client::Client;
pub(crate) use options::deadline_from_now;
pub use options::{
    batch_deadline, bound_until, effective_timeout, is_long_operation, request_deadline,
    resolve_host, BrowserWsOptions, ConnectLocalOptions, ConnectOptions, KeyConnectOptions,
    KeyLocalOptions, ReconnectLocalOptions, ReconnectOptions, DEFAULT_CONNECT_TIMEOUT,
    DEFAULT_HANDSHAKE_TIMEOUT, DEFAULT_REQUEST_TIMEOUT,
};
pub use resume::ReconnectState;

#[cfg(test)]
pub(crate) use client::{
    test_holder_verifier, TEST_CONNECTION_NONCE, TEST_GENERATION, TEST_GENERATION_NONCE,
    TEST_HANDLE, TEST_HOLDER_KEY, TEST_INTERNAL_IDENTITY,
};
