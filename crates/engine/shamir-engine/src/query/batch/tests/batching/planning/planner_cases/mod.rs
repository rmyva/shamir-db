//! Split replacement for `planner_tests.rs` (layout limit: 1000 lines/file).
//!
//! Contents are a complete copy of the migrated planner tests, partitioned
//! by topic. The old `planner_tests.rs` must be deleted by the orchestrator
//! once these files are validated.

mod after_ordering;
mod basic_planning;
mod dependencies;
use scope::scope;
mod scope;
mod write_operations;
