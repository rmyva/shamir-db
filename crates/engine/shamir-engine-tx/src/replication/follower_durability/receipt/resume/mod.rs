//! Resume (S5c-X PR6b-2): find, validate, and match an outstanding receipt
//! left by a crashed follower apply.

pub(crate) mod abandon;
pub mod activation;
pub(crate) mod identity;
pub(crate) mod lookup;
pub(crate) mod unwritten_proof;
pub mod worker;

pub(crate) use lookup::{lookup, match_offered, tail_events};
