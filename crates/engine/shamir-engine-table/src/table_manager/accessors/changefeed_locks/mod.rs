//! Changefeed and lock accessor impl blocks on `TableManager` (grouped to
//! keep the parent folder within the entry limit).

pub(crate) mod table_manager_changefeed;
pub(crate) mod table_manager_locks;
mod table_manager_read_locks;
