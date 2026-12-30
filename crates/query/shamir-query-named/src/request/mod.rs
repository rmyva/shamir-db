//! A parsed request: the names it needs and the bytes it becomes. In `offline`
//! is the half of the program that writes such a request.

mod named_request;
mod names;
mod offline;
mod repos;
mod resolver;
mod wire;

pub(crate) use repos::{repo_of_table, repository_of, MAIN};
pub(crate) use resolver::{Collector, Lookup, Resolver};
pub(crate) use wire::{encode, Key, Wire, OPERAND_TAG};

pub use named_request::{parse, parse_with_draft, requests_with_hmac, NamedRequest};
pub use names::{NameUse, Names, RepoNames, Wanted};
pub use offline::{
    to_named_request, Confirm, NamedRefusal, NamedReply, NamedReplyError, NamedResult,
};

#[cfg(test)]
pub(crate) use offline::{Raising, Spelling};
