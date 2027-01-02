//! Cross-field comparison for Phase B.
//!
//! [`CrossFieldCompare`] describes a binary relation between two field paths
//! in the *same* record (e.g. `start <= end`).  The check operates entirely
//! by-name via [`RecordFields`](crate::validator::record_fields::RecordFields)
//! — no interning ids leak into user-facing code.

use std::cmp::Ordering;

use shamir_query_types::read::{FieldId, IdPath};
use shamir_types::record_view::{scalar_ref_cmp_qv, Kind, ScalarRef};
use shamir_types::types::value::QueryValue;

use crate::validator::record_fields::RecordFields;

use CompareOp::*;

/// Binary comparison operator between two scalar fields.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CompareOp {
    /// `a < b`
    Lt,
    /// `a <= b`
    Le,
    /// `a == b`
    Eq,
    /// `a != b`
    Ne,
    /// `a >= b`
    Ge,
    /// `a > b`
    Gt,
}

impl CompareOp {
    /// Evaluate `op(lhs, rhs)` for two borrowed scalars.
    ///
    /// Returns `None` when the two scalars are not orderable together
    /// (different incomparable type families, or either is a container).
    /// A `None` result means the check cannot decide and the caller should
    /// record a `compare_type_mismatch` error rather than silently accept.
    pub fn eval_scalar(self, lhs: ScalarRef<'_>, rhs: ScalarRef<'_>) -> Option<bool> {
        // Ordering via partial_cmp on ScalarRef is not provided; we compute
        // the ordering inline for the comparable families (Null/Bool/Int/F64
        // cross Int/F64/Str/Bin).  Cross-family (e.g. Str vs Int) → None.
        scalar_ordering(lhs, rhs).map(|ord| self.holds(ord))
    }

    fn holds(self, ord: Ordering) -> bool {
        match self {
            Lt => ord == Ordering::Less,
            Le => ord != Ordering::Greater,
            Eq => ord == Ordering::Equal,
            Ne => ord != Ordering::Equal,
            Ge => ord != Ordering::Less,
            Gt => ord == Ordering::Greater,
        }
    }
}

/// Cross-field comparison: `self.path  OP  other.path` (§11 rule `.16` —
/// the comparison addresses the *other field of this record*).
///
/// Both paths are numeric [`IdPath`]s resolved from the same `RecordFields`.
/// If either path is absent the check is silently skipped (a `required` rule
/// on that field is the right way to catch absence; cross-field comparison is
/// about the *relation* between two present values).
#[derive(Debug, Clone, PartialEq)]
pub struct CrossFieldCompare {
    /// The other field path to compare against (the left operand is the
    /// rule's own `path`).
    pub other: IdPath,
    /// The comparison operator.
    pub op: CompareOp,
}

impl CrossFieldCompare {
    /// Construct a cross-field rule: `self-path  op  other-path`.
    pub fn new(other: IdPath, op: CompareOp) -> Self {
        Self { other, op }
    }

    /// Run the comparison against `fields`, using `self_path` as the left
    /// operand.  Returns `Some(true)` if the relation holds, `Some(false)`
    /// if it is violated, and `None` if the check could not be evaluated
    /// (either path absent, or the values are not mutually orderable).  The
    /// caller decides how to surface a `None`.
    pub fn check(&self, fields: &dyn RecordFields, self_path: &[FieldId]) -> CrossFieldResult {
        let (Some(lhs), Some(rhs)) = (
            operand(fields, self_path),
            operand(fields, self.other.segments()),
        ) else {
            return CrossFieldResult::Skipped;
        };

        match ordering(lhs, rhs).map(|ord| self.op.holds(ord)) {
            Some(true) => CrossFieldResult::Ok,
            Some(false) => CrossFieldResult::Violated,
            None => CrossFieldResult::TypeMismatch,
        }
    }
}

/// One side of a comparison: a value that is present.
enum Operand<'a> {
    Scalar(ScalarRef<'a>),
    /// A decimal or big integer.
    Exact(QueryValue),
    /// A container: ordered against nothing.
    Unordered,
}

/// `None` when the path is absent.
fn operand<'a>(fields: &'a dyn RecordFields, path: &[FieldId]) -> Option<Operand<'a>> {
    if let Some(scalar) = fields.scalar(path) {
        return Some(Operand::Scalar(scalar));
    }
    match fields.present(path)? {
        Kind::NonComparable => fields.named_value(path).map(Operand::Exact),
        _ => Some(Operand::Unordered),
    }
}

fn ordering(a: Operand<'_>, b: Operand<'_>) -> Option<Ordering> {
    match (a, b) {
        (Operand::Scalar(a), Operand::Scalar(b)) => scalar_ordering(a, b),
        (Operand::Scalar(a), Operand::Exact(b)) => scalar_ref_cmp_qv(a, &b),
        (Operand::Exact(a), Operand::Scalar(b)) => scalar_ref_cmp_qv(b, &a).map(Ordering::reverse),
        (Operand::Exact(QueryValue::Dec(a)), Operand::Exact(QueryValue::Dec(b))) => Some(a.cmp(&b)),
        (Operand::Exact(QueryValue::Big(a)), Operand::Exact(QueryValue::Big(b))) => Some(a.cmp(&b)),
        _ => None,
    }
}

/// Outcome of a cross-field comparison.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CrossFieldResult {
    /// The relation holds.
    Ok,
    /// The relation is violated (`field_error("compare_violation")`).
    Violated,
    /// The two values are not mutually orderable (`field_error("compare_type_mismatch")`).
    TypeMismatch,
    /// Either path is absent — the check is silently skipped.
    Skipped,
}

/// Compute a total [`Ordering`] for two comparable scalars.
///
/// Mirrors the comparison families in `scalar_ref::scalar_ref_cmp`:
/// Null==Null, Bool<Bool, Int/Int (and cross Int/F64), F64/F64, Str/Str.
/// Returns `None` for any other pair (Bin, cross-type Str vs Int, etc.).
fn scalar_ordering(a: ScalarRef<'_>, b: ScalarRef<'_>) -> Option<Ordering> {
    match (a, b) {
        (ScalarRef::Null, ScalarRef::Null) => Some(Ordering::Equal),
        (ScalarRef::Bool(x), ScalarRef::Bool(y)) => Some(x.cmp(&y)),
        (ScalarRef::Int(x), ScalarRef::Int(y)) => Some(x.cmp(&y)),
        (ScalarRef::Int(_), ScalarRef::F64(y)) => scalar_ref_cmp_qv(a, &QueryValue::F64(y)),
        (ScalarRef::F64(x), ScalarRef::Int(_)) => {
            scalar_ref_cmp_qv(b, &QueryValue::F64(x)).map(Ordering::reverse)
        }
        (ScalarRef::F64(x), ScalarRef::F64(y)) => x.partial_cmp(&y),
        (ScalarRef::Str(x), ScalarRef::Str(y)) => Some(x.cmp(y)),
        _ => None,
    }
}
