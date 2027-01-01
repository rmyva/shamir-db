//! Filter evaluation core: the query-value evaluator, the bytes-level
//! pre-filter and the evaluation context, with what a read counts and notes.

pub mod eval;
pub mod eval_bytes;
pub mod eval_context;
pub mod read_budget;
pub mod row_versions;
