//! Authenticated session flows and shared connection-session state.

pub(crate) mod first_frame;
pub(crate) mod key_login;
pub(crate) mod reconnect;
pub(crate) mod request;
pub(crate) mod scram_activation;
#[cfg(test)]
mod tests;
