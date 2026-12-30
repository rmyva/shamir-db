//! Strict JSON: a bounded tree, places in it, the exact-value tags and the
//! refusals that name a place.

mod error;
mod number;
mod parse;
mod place;
mod tag;
mod value;

pub(crate) use number::MAX_SAFE_INTEGER;
pub(crate) use parse::parse;
#[cfg(test)]
pub(crate) use parse::MAX_BYTES;
pub(crate) use place::{clip, path_of, Place};
pub(crate) use tag::{name as tag_name, tagged, Tagged};
pub(crate) use value::{Json, Members};

pub use error::{NamedError, NamedErrorKind};
