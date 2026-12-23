//! Lowering of the operations on strings and lists, lambdas included.

mod combinators;
mod lambda;
mod lists;
mod strings;

pub(in crate::back::lower) use combinators::{is_combinator, lower_combinator};
pub(in crate::back::lower) use lambda::lower_lambda;
pub(in crate::back::lower) use lists::{build_list, is_sequence_builtin, lower_sequence_builtin};
pub(in crate::back::lower) use strings::{lower_char_at, lower_concat};
