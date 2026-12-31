//! The named JSON form of a `DbRequest` and of its `DbResponse`, translated to
//! and from the numeric wire. The form is described in `NAMED_FORM.md`.
//!
//! A program without a server writes requests by name and reads the replies:
//!
//! ```text
//! OfflineNames, builder::*          -> OfflineRequest the ordinary builders, names from a local dictionary
//! to_named_request(request, confirm)-> String         the JSON text a mcp-jack client sends
//! NamedReply::parse(text)           -> NamedReply     results by alias, or the refusal with its outcome
//! ```
//!
//! The server does the opposite, with what is in [`server`].
//!
//! This crate has no I/O, no async and needs no client.

mod json;
mod lower;
mod reply;
mod request;
mod tables;

pub use json::{NamedError, NamedErrorKind};
pub use reply::Outcome;
pub use request::{
    to_named_request, Confirm, NamedRefusal, NamedReply, NamedReplyError, NamedResult,
};

/// The half of the server: what it does with a named request and its reply.
///
/// ```text
/// parse(bytes)                      -> NamedRequest   strict JSON, checked against the tables and the decoder
/// NamedRequest::wanted()            -> Wanted         field names per repository, read or write
/// NamedRequest::encode(names)       -> Vec<u8>        numeric MessagePack, scopes included
///
/// NamedRequest::reply_plan(names)   -> ReplyPlan      labels, nested bodies, repositories
/// wanted_ids(plan, reply)           -> WantedIds      field ids per repository that need a name
/// render(plan, reply, ids, limit)   -> Rendered       what the request did, and the named JSON
/// ```
///
/// The server resolves names and ids between its steps; there is no dictionary
/// here. A request is decoded by
/// `shamir_query_types::wire::preflight::decode_db_request`, so every check of
/// the numeric wire applies to it; `parse` runs it too, so no name is asked for
/// that a refused request would register. A reply is what `encode_reply` of the
/// same module writes.
pub mod server {
    pub use crate::reply::{
        passes_later, render, wanted_ids, IdNames, Ids, NamedOperation, Rendered, ReplyPlan,
        RepoIds, WantedIds,
    };
    pub use crate::request::{
        parse, parse_with_draft, requests_with_hmac, NameUse, NamedRequest, Names, RepoNames,
        Wanted,
    };
}

// The tests take both halves from the root.
#[cfg(test)]
use server::*;

/// The query builder, so that a program needs this one dependency.
pub use shamir_query_builder as builder;
pub use shamir_query_builder::batch::offline::{Offline, OfflineNames, OfflineRequest, UNSIGNED};
/// What the administrative builders take, such as `admin::observe::ReadLogReq`.
pub use shamir_query_types::admin;
pub use shamir_query_types::batch::VisibilityWait;
pub use shamir_query_types::wire::DbRequest;
pub use shamir_types::codecs::basic::from_query_value;
pub use shamir_types::types::record_id::RecordId;
pub use shamir_types::types::value::QueryValue;

#[cfg(test)]
mod tests;
