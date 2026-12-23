use crate::front::{ExprId, ExprKind};

use super::super::pass::entry::{expr_span, report, Checker};

/// Returns the value of a direct string literal, transparent grouping
/// parentheses allowed.
pub(in crate::sem::check::builtins) fn literal_string(c: &Checker, expr: ExprId) -> Option<String> {
    match c.module.expression(expr).map(|node| node.kind.clone()) {
        Some(ExprKind::String(value)) => Some(value),
        Some(ExprKind::Group(inner)) => literal_string(c, inner),
        _ => None,
    }
}

/// Reports `T012` unless `expr` is a direct string literal.
pub(in crate::sem::check::builtins) fn require_literal(
    c: &mut Checker,
    expr: ExprId,
    message: String,
) {
    if literal_string(c, expr).is_none() {
        let span = expr_span(c, expr);
        report(c, "T012", message, span);
    }
}
