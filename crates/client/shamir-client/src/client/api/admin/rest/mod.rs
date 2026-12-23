//! The REST session: obtained over the authenticated connection, used for
//! `ping` and stateless requests over HTTPS.

mod http;
mod prepared;
mod session;
mod trust;

#[cfg(test)]
mod tests;

pub use prepared::RestPreparedRequest;
pub use session::RestSession;
