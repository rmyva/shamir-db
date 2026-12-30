//! Refusals of the server. They are replies like any other, and one whose field
//! cannot be named is still told: the refusal matters more.

mod read;
mod transaction;
mod verdict;
mod words;
mod write;

pub(super) use verdict::{Refusal, Verdict};
