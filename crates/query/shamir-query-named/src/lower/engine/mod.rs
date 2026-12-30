//! The generic routine: structs, enums and scalars by the tables.

mod enums;
mod scalar;
mod structs;
mod types;

pub(super) use scalar::{text, unsigned};
pub(super) use structs::object;
