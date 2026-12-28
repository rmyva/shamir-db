//! Durability regressions of the segment: the directory-entry barrier
//! (`dir_sync_tests`), bounded frame recovery (`frame_recovery_tests`) and
//! the write/sync-failure quarantine (`wal_segment_poison_tests`).

mod dir_sync_tests;
mod frame_recovery_tests;
pub mod wal_segment_poison_tests;
