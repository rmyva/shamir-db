//! Guard manifest: RAII guards and barriers around table-manager state.

pub mod in_flight_create_guard;
pub(crate) mod owned_write;
pub(crate) mod rename_freeze_guard;
pub mod row_commit_locks;
pub mod writer_drain_barrier;

#[cfg(test)]
mod tests;
