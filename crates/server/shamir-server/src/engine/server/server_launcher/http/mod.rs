//! HTTP listener launch support: boot guard, the REST listener and its
//! control side, the session verifier/dispatcher and their tests.

mod boot_guard;
mod rest_control;
mod rest_dispatcher;
mod rest_listener;
mod rest_session_verifier;

#[cfg(test)]
mod tests;

pub(super) use boot_guard::BootGuard;
pub(crate) use rest_control::RestControl;
pub(super) use rest_dispatcher::RestDispatcherImpl;
pub(super) use rest_listener::{rest_nonce_store, spawn_rest_listener, RestTls};
pub(super) use rest_session_verifier::RestSessionVerifierImpl;
