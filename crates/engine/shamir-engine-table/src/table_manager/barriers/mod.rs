//! DDL write-barrier impl blocks on `TableManager` and the RAII
//! `WriteBarrierGuard` (engine sweep T1, W4; split from the tail of
//! `table_manager.rs`).
//!
//! Declared as a child tree of `table_manager` in `table_manager.rs`, so
//! every file here can see `TableManager`'s private/`pub(super)` fields.

pub(super) mod ddl_barriers;
pub(super) mod guard;
mod unreplayed_commits;

pub use ddl_barriers::RenameFreezeError;
pub(super) use unreplayed_commits::UnreplayedRow;
