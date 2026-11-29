//! Filter DTO module — pure data shapes. Evaluation logic lives in
//! `shamir-engine::query::filter::{eval, eval_context}`.

#[path = "modules/cond.rs"]
pub mod cond;
#[path = "modules/filter_enum.rs"]
pub mod filter_enum;
#[path = "modules/filter_expr.rs"]
pub mod filter_expr;
#[path = "modules/filter_value.rs"]
pub mod filter_value;
#[path = "modules/filter_wire.rs"]
pub mod filter_wire;
#[path = "modules/fn_call.rs"]
pub mod fn_call;

#[cfg(test)]
mod tests;

pub use cond::Cond;
pub use filter_enum::{
    check_filter_depth, check_filter_depth_at, check_filter_value_depth, check_select_expr_depth,
    Filter, ValueCompareOp, MAX_FILTER_DEPTH,
};
pub use filter_expr::{FieldPath, FilterExpr, FilterExprOp};
pub use filter_value::{
    filter_value_to_query_value, query_value_to_filter_value, FilterValue,
    FilterValueConversionError,
};
pub use fn_call::FnCall;
