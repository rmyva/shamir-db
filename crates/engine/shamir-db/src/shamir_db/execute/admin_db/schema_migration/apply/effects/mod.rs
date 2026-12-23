//! What an operation of a run does to the stored objects: where its effect is
//! looked for, what a refused one left alone, what an earlier refused run
//! already did.

pub(super) mod carried;
pub(super) mod ddl_postconditions;
pub(in crate::shamir_db::execute::admin_db_schema_migration) mod later;
pub(super) mod refusal;
pub(super) mod stop;
pub(super) mod verify;
