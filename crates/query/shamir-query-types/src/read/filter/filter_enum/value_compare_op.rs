//! Comparison operator of `Filter::ValueCompare`.

use serde::{Deserialize, Serialize};

/// Comparison operator for [`Filter::ValueCompare`] — a value-vs-value
/// comparison with no record/field involved. Mirrors the 6 comparison
/// variants of `shamir-engine`'s `CompareOp` (kept as a separate type here
/// since `shamir-query-types` does not depend on `shamir-engine`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ValueCompareOp {
    Eq,
    Ne,
    Gt,
    Gte,
    Lt,
    Lte,
}
