//! `tx::drainer`: the drainer type is public, its internals crate-internal.

pub use shamir_engine_tx::drainer::Drainer;

#[cfg(test)]
pub(crate) use shamir_engine_tx::drainer::*;
