//! The named JSON form of a `DbRequest` and of its `DbResponse`, translated to
//! and from the numeric wire.
//!
//! ```text
//! parse(bytes)                      -> NamedRequest   strict JSON, checked against the tables and the decoder
//! NamedRequest::wanted()            -> Wanted         field names per repository, read or write
//! NamedRequest::encode(names)       -> Vec<u8>        numeric MessagePack, scopes included
//!
//! NamedRequest::reply_plan(names)   -> ReplyPlan      labels, nested bodies, repositories
//! wanted_ids(plan, reply)           -> WantedIds      field ids per repository that need a name
//! render(plan, reply, ids, limit)   -> Rendered       what the request did, and the named JSON
//! ```
//!
//! The caller resolves names and ids between the steps; this crate has no
//! dictionary, no I/O and no async. A request is decoded by
//! `shamir_query_types::wire::preflight::decode_db_request`, so every check of
//! the numeric wire applies to it; `parse` runs it too, so no name is asked for
//! that a refused request would register. A reply is what `encode_reply` of the same
//! module writes. The form is described in `NAMED_FORM.md`.

mod json;
mod lower;
mod reply;
mod request;
mod tables;

pub use json::{NamedError, NamedErrorKind};
pub use reply::{
    passes_later, render, wanted_ids, IdNames, Ids, NamedOperation, Outcome, Rendered, ReplyPlan,
    RepoIds, WantedIds,
};
pub use request::{
    parse, parse_with_draft, requests_with_hmac, NameUse, NamedRequest, Names, RepoNames, Wanted,
};

#[cfg(test)]
mod tests;
