//! The walk from the named form to the numeric tree: one generic routine over
//! the tables, and a rule of its own for the types the clients handle apart
//! (`BRIDGE_HANDLERS` in the TypeScript bridge, `db-bridge.ts`).

mod batch;
mod engine;
mod lowering;
mod read;
mod scope;
mod value;

pub(crate) use batch::request_plan;
pub(crate) use lowering::Lowering;
#[cfg(test)]
pub(crate) use value::TARGET_READS;
pub(crate) use value::{nav_step, Level, EVENT_MEMBERS, EXPRESSIONS};
