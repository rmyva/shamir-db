//! Checks of the operations on strings, byte strings and lists.

mod calls;
mod combinators;
mod operators;
#[cfg(test)]
mod tests;

pub(in crate::sem::check::builtins) use calls::check_sequence_call;
pub(in crate::sem::check::builtins) use combinators::check_combinator;
pub(in crate::sem::check) use combinators::reject_lambda;
pub(in crate::sem::check) use operators::{check_concat, concatenates, element_type};
