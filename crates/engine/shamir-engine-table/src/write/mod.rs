//! Non-transactional write execution (`execute_*_tx`) on `TableManager`.

mod delete;
mod insert;
mod set;
mod update;

pub use set::given_set_reply;
pub use update::RowBudget;

#[cfg(test)]
pub(crate) use update::newest_row_via;

#[doc(hidden)]
pub mod write_helpers;

#[cfg(test)]
mod tests;
