//! The helpers of the combinators: each calls its lambda function directly,
//! `(captures, element...) -> result`.

mod filter;
mod fold;
mod map;
mod value;

pub(crate) use filter::emit_filter;
pub(crate) use fold::emit_fold;
pub(crate) use map::emit_map;
pub(in crate::back::runtime::list) use value::load_value;
