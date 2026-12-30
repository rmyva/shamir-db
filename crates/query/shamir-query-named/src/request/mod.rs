//! A parsed request: the names it needs and the bytes it becomes.

mod encode;
mod named_request;
mod names;
mod repos;
mod resolver;
mod wire;

pub(crate) use encode::encode;
pub(crate) use repos::{repo_of_table, repository_of, MAIN};
pub(crate) use resolver::{Collector, Lookup, Resolver};
pub(crate) use wire::{Key, Wire};

pub use named_request::{parse, parse_with_draft, requests_with_hmac, NamedRequest};
pub use names::{NameUse, Names, RepoNames, Wanted};
