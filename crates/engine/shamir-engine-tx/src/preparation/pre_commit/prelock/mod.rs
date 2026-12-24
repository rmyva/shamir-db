pub(super) mod changed_rows;
mod interner;
mod pipeline;
mod row_locks;
mod unique_revalidation;

pub(in crate::tx) use pipeline::pre_commit_prelock;
