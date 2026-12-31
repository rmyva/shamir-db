//! The walk over a reply: one generic routine over the tables, and a rule of
//! its own for the types the clients handle apart. The names are collected and
//! filled in by the same walk, so neither pass sees an id the other does not.

mod dictionary;
mod engine;
mod fault;
mod result;
mod root;
mod value;

pub use root::{render, wanted_ids};
pub(crate) use value::value_id;

#[cfg(test)]
pub(crate) use engine::named_structs;
