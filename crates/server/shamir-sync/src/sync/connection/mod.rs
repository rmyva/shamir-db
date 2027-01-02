//! Per-connection orchestration — TLS accept → optional WS upgrade →
//! pre-Argon2id binding-mode check → rate-limit → strict first-frame
//! dispatch (SCRAM activation / key login / reconnect) under latency
//! padding → lockout register/reset → session-family admission →
//! request loop with `dispatch_request_view` → 5s grace + audit emit on
//! terminal events.
//!
//! This module wires every security primitive defined elsewhere in
//! `shamir-connect` (lockout, rate_limit, argon2_semaphore,
//! latency, audit_chain, session-family store, dispatch_request_view).

pub mod conn_limiter;

mod flow;
mod handshake;
mod request_loop;
mod session;
mod support;

// #2203: the strict peer-frame decode helper, rehomed to `support` so the
// handshake decoder sites — and the replication transport's peer payload
// decoders — share the one helper. `pub(crate)` so sibling modules under
// `sync` (replication follower loop) can reach it.
pub(crate) use support::strict_decode;

pub use flow::request::ConnectionSession;
#[cfg(test)]
pub(crate) use handshake::checked_query_version;
#[cfg(test)]
pub(crate) use handshake::handshake_budget;
pub use handshake::{handle_connection, handle_connection_with_guard};
pub use request_loop::request_loop;
#[cfg(test)]
pub(crate) use session::auth_ok_hints;
pub(crate) use session::in_flight_guard;
pub use session::wire;
pub use session::{ConnTasks, ConnectionContext, SessionSettings};
pub use support::reply_room::{reply_room, with_reply_room};
pub use support::request_budget::{
    AdmittedRequest, RequestBudget, MAX_INFLIGHT_REQUEST_BYTES, UNCHARGED_REQUEST_BYTES,
};
// Root re-export path for the dictionary-provider seam (delivery §5):
// `session` itself is private, so shamir-server names the trait via
// `shamir_sync::DictionaryProvider` (lib.rs re-exports through here).
pub(crate) use session::dict;
