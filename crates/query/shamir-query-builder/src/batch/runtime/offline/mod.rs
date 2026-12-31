//! Requests of a program without a server, written by name: they become the
//! named form that a mcp-jack client sends (`shamir-query-named`), and nothing
//! else.
//!
//! The builders put field ids into what they make. Here [`OfflineNames`] gives
//! the ids, and three things keep them out of a numeric request:
//!
//! 1. A [`Batch<Offline>`](crate::batch::Batch) and an [`OfflineRequest`] have no
//!    method that gives a `BatchRequest`, a `DbRequest` or bytes to send.
//! 2. The scopes of [`OfflineNames`] declare themselves, so a builder that makes
//!    a bare wire value refuses them, and so does a numeric batch.
//! 3. The codec refuses the ids
//!    ([`FieldId::is_local`](shamir_query_types::read::FieldId::is_local)): a
//!    filter or a column made here cannot be sent, wherever it was put.

mod kind;
mod lost;
mod names;
mod request;

pub use kind::{BatchKind, Numeric};
pub use lost::Offline;
pub use names::OfflineNames;
pub use request::{OfflineRequest, UNSIGNED};

#[doc(hidden)]
pub use lost::{BodyNames, EntryNames};
#[doc(hidden)]
pub use request::Draft;

pub(crate) use names::is_offline;
pub(in crate::batch) use names::Fields;

#[cfg(test)]
mod tests;
