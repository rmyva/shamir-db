//! UPDATE execution (`execute_update_tx`) on `TableManager`.
mod current_rows;
mod execute;
mod row_budget;
mod select_rows;
pub use row_budget::RowBudget;

#[cfg(test)]
pub(crate) use current_rows::newest_row_via;
