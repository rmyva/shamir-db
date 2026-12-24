//! `ON DELETE CASCADE` and `ON DELETE SET NULL`.
//!
//! The whole tree is planned before the first row changes: a deleted child may
//! be a parent itself, and a reference with `RESTRICT` anywhere in the tree
//! refuses the command. The plan is applied in the transaction of the command,
//! so it is committed or lost with it.
//!
//! What another transaction may do meanwhile is described in `fk_restrict`.

mod apply;
mod plan;

pub(crate) use apply::apply_cascade_plan;
pub(crate) use plan::plan_cascade;
