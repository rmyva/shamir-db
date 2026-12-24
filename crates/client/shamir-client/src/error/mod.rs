//! Errors of the SDK. Re-exports only.

mod client_error;
mod close_cause;
mod constructors;
mod fault;
mod identity;
mod strict_decode;

pub use client_error::ClientError;
pub use close_cause::CloseCause;
pub(crate) use constructors::client_batch_error;
pub(crate) use fault::{detailed_fault, render_fault};
pub use fault::{fault_words, rendered_limit};
pub use identity::{IdentityFailure, PendingRotation, ServerIdentityChange};
pub(crate) use strict_decode::{decode_strict, reply_decode_refusal};
