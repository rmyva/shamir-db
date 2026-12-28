//! Segment file tests, split by topic: `durability` (dir barrier, frame
//! recovery, poison/quarantine), `hostile` (deterministic mutation suites),
//! plus segment behaviour and the sink.

pub mod durability;
mod hostile;
pub mod wal_segment_tests;
pub mod wal_sink_tests;
