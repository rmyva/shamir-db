mod accounting;
mod commit;
mod dependency;
mod policy;
mod propagation;

pub(in crate::query::batch) use dependency::{failure_result, has_receipt, required, scope};
pub(in crate::query::batch) use policy::{inherit, validate};

pub(in crate::query::batch) use accounting::{
    receipt_size, reserve, write_result_to_query_result_with_encoding,
};

pub(crate) use commit::{commit_implicit, commit_implicit_with_cancel};
// #2196: the probed commit is used ONLY by the
// implicit insert/upsert arms inside `crate::query::batch` — re-exported at
// that bounded visibility, matching their definition visibility.
pub(in crate::query::batch) use commit::commit_implicit_with_cancel_probed;
pub(in crate::query::batch) use propagation::{attach, execute_plan, filter, is_selected, stamp};

#[cfg(test)]
mod tests;
