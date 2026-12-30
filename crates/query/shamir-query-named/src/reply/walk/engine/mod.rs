//! The generic routine: structs, enums and scalars by the tables.

mod absence;
mod enums;
mod structs;
mod types;

#[cfg(test)]
pub(crate) use absence::named_structs;
pub(super) use enums::numbered;
