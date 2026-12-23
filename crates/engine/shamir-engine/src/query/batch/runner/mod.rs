//! Query execution: the stage-runner internals (`query_runner`), bound values,
//! `$param` substitution and result-size accounting.

pub(super) mod bound_value;
pub(super) mod param_subst;
pub(super) mod producers;
pub(super) mod query_runner;
pub(super) mod result_size;
