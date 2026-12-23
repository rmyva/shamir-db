//! Typed admin calls and the signing of HMAC-gated operations.

mod operations;
mod rest;
mod signing;

pub use operations::KeyEnrollmentChallenge;
pub use rest::{RestPreparedRequest, RestSession};
pub use signing::Signable;
