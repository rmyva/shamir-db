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
//! That is the half of the server. A program without a server has the other one:
//!
//! ```text
//! OfflineNames, builder::*          -> OfflineRequest the ordinary builders, names from a local dictionary
//! to_named_request(request, confirm)-> String         the JSON text a mcp-jack client sends
//! NamedReply::parse(text)           -> NamedReply     results by alias, or the refusal with its outcome
//! ```
//!
//! The server resolves names and ids between its steps; this crate has no
//! dictionary of its own, no I/O, no async and needs no client. A request is decoded by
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
    parse, parse_with_draft, requests_with_hmac, to_named_request, Confirm, NameUse, NamedRefusal,
    NamedReply, NamedReplyError, NamedRequest, NamedResult, Names, RepoNames, Wanted,
};

/// The query builder, so that a program needs this one dependency.
pub use shamir_query_builder as builder;
pub use shamir_query_builder::batch::offline::{Offline, OfflineNames, OfflineRequest, UNSIGNED};
pub use shamir_query_types::batch::VisibilityWait;
pub use shamir_query_types::wire::DbRequest;
pub use shamir_types::codecs::basic::from_query_value;
pub use shamir_types::types::record_id::RecordId;
pub use shamir_types::types::value::QueryValue;

#[cfg(test)]
mod tests;
