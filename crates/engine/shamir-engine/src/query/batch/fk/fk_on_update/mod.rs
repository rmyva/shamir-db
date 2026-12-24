//! `ON UPDATE` of a foreign key: what happens to child rows when an `UPDATE` or
//! an upsert gives a parent row another key.
//!
//! - **Restrict** refuses the command while a child row holds the old key.
//! - **Cascade** writes the new key into the child rows. If other tables refer
//!   to that field of the child, their rows follow, to any depth.
//! - **SetNull** empties the field; tables that refer to it follow too.
//!
//! A command that touches no referred field costs one look into the cached map
//! of references. The new key must be a plain value: a computed one is refused
//! with `fk_update_unsupported_new_value`, because nothing can be written into
//! the children before it is known.
//!
//! Everything is planned before the first row changes and applied in the
//! transaction of the command. What another transaction may do meanwhile is
//! described in `fk_restrict`.

mod apply;
mod plan;

pub(crate) use apply::apply_fk_update_plan;
#[cfg(test)]
pub(crate) use plan::discover_on_update_refs;
pub(crate) use plan::plan_fk_on_update;
