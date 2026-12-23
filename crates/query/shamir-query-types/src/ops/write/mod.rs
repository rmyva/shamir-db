//! Write-operation DTOs (Insert, Update, Set, Delete) + WriteResult.

pub mod insert_conflict;
pub mod inserted_record;
pub mod operand;
pub mod types;
pub mod write_result;

#[cfg(test)]
mod tests;

pub use insert_conflict::{ConflictAction, InsertConflict};
pub use inserted_record::InsertedRecord;
pub use operand::DVal;
pub use serde_bytes::ByteBuf;
pub use types::{
    DeleteOp, DeleteSelect, InsertOp, InsertSelect, SetOp, UpdateOp, UpdateReturnMode, UpdateSelect,
};
pub use write_result::WriteResult;
