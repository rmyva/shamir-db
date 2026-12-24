//! Foreign-key referential-action enforcement (RESTRICT / CASCADE /
//! SET NULL) for the batch DELETE, UPDATE and upsert paths.

mod child_rows;
pub(super) mod fk_actions;
pub(super) mod fk_on_update;
pub(super) mod fk_restrict;
pub mod reverse_fk_scan;

#[cfg(test)]
pub(crate) use child_rows::scalar_ref_matches_qv;
