//! Values of records and of audit details, field paths and the expressions of
//! schema rules.

mod data;
mod filter_value;
mod packed_value;
mod path;

pub(crate) use filter_value::id as value_id;
