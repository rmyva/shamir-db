//! Batch runtime knobs: the `Batch`/`Handle` pair, durability,
//! isolation levels, subscribe sources, and requests written by name without a
//! server.

pub mod durability;
pub mod handle;
pub mod isolation;
pub mod offline;
pub mod subscribe;
