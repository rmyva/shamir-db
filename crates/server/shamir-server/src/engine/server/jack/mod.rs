//! The mcp-jack listener: signed database requests in the named form, one per
//! HTTP connection.
//!
//! ```text
//! transport (shamir-transport-jack)   signature, encryption, replay, limits
//!   identity   the key names the account; one session per key
//!   request    named form -> field names -> the handler of every transport
//!   reply      numeric reply -> named form, or why it is not shown
//!   observe    metrics, and the audit of sessions and of lost replies
//! ```
//!
//! Off by default (`security.jack_listener`): then no port is open, no key
//! exists and the directory keeps no index of mcp-jack key ids.
//!
//! A request runs to its end without its caller. The transport tells whether the
//! reply was delivered ([`shamir_transport_jack::JackReceipt`]); without it the
//! transaction or cursor of the request ends, as with the connection of the
//! other transports.
//!
//! A refusal of this module is a named reply of the kind `error` with
//! `outcome` (`not_applied`, `applied`, `unknown`), `retryable` and
//! `request_id`, the number the activity view and the slow-query log show as
//! the client's request id.

mod identity;
mod listener;
mod observe;
mod reply;
mod request;

#[cfg(test)]
mod tests;

#[cfg(test)]
pub(in crate::engine::server) use listener::bind_jack_listener;
#[cfg(test)]
use listener::serve_after_metrics_ready;
pub(in crate::engine::server) use listener::{
    bind_jack_listener_with_metrics_gate, register_zero_metrics, JackServices,
};
