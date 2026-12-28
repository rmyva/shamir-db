//! Async TLS+SCRAM client with rid-demux multiplexer.
//!
//! After the handshake a background reader task owns the `ReadHalf` and
//! routes every incoming frame to the caller that is waiting for its
//! `request_id` via a `oneshot` channel stored in a pending map.
//!
//! Concurrent callers can issue multiple requests in flight simultaneously:
//! each `execute`/`ping` call registers its oneshot **before** writing to
//! the socket, sends, then awaits the oneshot independently. Responses arrive in
//! completion order (not send order); the reader task matches each by `rid`.

mod api;
mod handshake;
mod session;
pub(crate) use session::deadline_from_now;

#[cfg(test)]
pub(crate) use session::{long_batch_walks, reset_long_batch_walks};
pub(crate) mod transport;

pub mod cursor_stream;
pub mod subscription;

pub use transport::WssTrust;

pub use api::{KeyEnrollmentChallenge, RestPreparedRequest, RestSession, Signable};
pub use handshake::{CredentialKey, CredentialSigner, SignFuture, SignerError};
pub use session::{
    batch_deadline, bound_until, effective_timeout, is_long_operation, request_deadline,
    resolve_host, BrowserWsOptions, Client, ConnectLocalOptions, ConnectOptions, KeyConnectOptions,
    KeyLocalOptions, ReconnectLocalOptions, ReconnectOptions, ReconnectState,
    DEFAULT_CONNECT_TIMEOUT, DEFAULT_HANDSHAKE_TIMEOUT, DEFAULT_REQUEST_TIMEOUT,
};

#[cfg(test)]
pub(crate) use api::{decode_db_response, encode_request_into};
#[cfg(test)]
pub(crate) use api::{decode_replication_status, replication_status_via};
#[cfg(test)]
pub(crate) use api::{encode_stamped_request_into, stamp_query_version};

#[cfg(test)]
pub(crate) use api::TestRequestFrame;

#[cfg(test)]
pub(crate) use handshake::{run_key_login, run_scram, KeyLoginRequest, ScramOutcome, ScramRequest};
#[cfg(test)]
pub(crate) use session::{
    test_holder_verifier, TEST_CONNECTION_NONCE, TEST_GENERATION, TEST_GENERATION_NONCE,
    TEST_HANDLE, TEST_HOLDER_KEY, TEST_INTERNAL_IDENTITY,
};

#[cfg(test)]
pub(crate) use transport::{
    await_pending_response, reader_task, HookPoint, Lifecycle, LifecycleHooks, ShutdownGuard,
};
