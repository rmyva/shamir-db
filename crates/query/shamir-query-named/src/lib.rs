//! Strict, synchronous named request parsing and numeric encoding.
//!
//! This crate is the pure client-side boundary: it has no dictionary transport,
//! async runtime, or I/O. Names are resolved only from an explicit `Names` map.

mod error;
mod named;
mod strict;
mod tables;

pub use error::{NamedError, NamedErrorKind};
pub use named::{encode, parse, NamedRequest, Names, Wanted};
pub const NAMED_FORM_VERSION: u32 = 1;

#[cfg(test)]
mod tests;
