//! The named JSON form of a `DbRequest`, lowered to the numeric wire.
//!
//! ```text
//! parse(bytes)             -> NamedRequest   strict JSON, checked against the tables
//! NamedRequest::wanted()   -> Wanted         field names per repository, read or write
//! NamedRequest::encode(..) -> Vec<u8>        numeric MessagePack, scopes included
//! ```
//!
//! The caller resolves the wanted names between the two steps; this crate has
//! no dictionary, no I/O and no async. The output is decoded by
//! `shamir_query_types::wire::preflight::decode_db_request`, so every check of
//! the numeric wire applies to it. The form is described in `NAMED_FORM.md`.

mod error;
mod json;
mod lower;
mod request;
mod tables;

pub use error::{NamedError, NamedErrorKind};
pub use request::{parse, NameUse, NamedRequest, Names, RepoNames, Wanted};

#[cfg(test)]
mod tests;
