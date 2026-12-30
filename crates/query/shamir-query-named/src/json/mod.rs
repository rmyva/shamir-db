//! Strict JSON: a bounded tree, places in it and the exact-value tags.

mod number;
mod parse;
mod place;
mod tag;
mod value;

pub(crate) use parse::parse;
#[cfg(test)]
pub(crate) use parse::MAX_BYTES;
pub(crate) use place::{clip, Place};
pub(crate) use tag::{tagged, Tagged};
pub(crate) use value::{Json, Members};
