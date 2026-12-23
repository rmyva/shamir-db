//! `push`, `set_at`, `slice`, `reverse`, `sort` and `keys`. Each returns a new
//! value; a list result has the type of the list it is built from.

use crate::api::Span;
use crate::front::ExprId;
use crate::sem::effects::{builtin_name, BuiltinId};
use crate::sem::types::{TypeData, TypeId};

use super::super::super::pass::entry::{
    error_type, expr_span, intern_list, primitive_type, report, Checker,
};
use super::super::super::pass::expression::{assignable, check_expression, report_mismatch};
use super::super::super::pass::statement::FunctionFrame;

/// Checks one of the sequence builtins against the type of its first argument;
/// `expected` types an empty list literal passed as that argument.
pub(in crate::sem::check::builtins) fn check_sequence_call(
    c: &mut Checker,
    frame: &mut FunctionFrame,
    bid: BuiltinId,
    call_span: Span,
    args: &[ExprId],
    expected: Option<TypeId>,
    depth: u32,
) -> TypeId {
    let name = builtin_name(bid);
    let arity = match bid {
        BuiltinId::SetAt | BuiltinId::Slice => 3,
        BuiltinId::Push => 2,
        _ => 1,
    };
    let subject = match args.first() {
        Some(&subject) if args.len() == arity => subject,
        _ => {
            let plural = if arity == 1 { "argument" } else { "arguments" };
            report(
                c,
                "T004",
                format!("builtin {name} expects {arity} {plural}"),
                call_span,
            );
            for &argument in args {
                check_expression(c, frame, None, argument, depth);
            }
            return error_type(c);
        }
    };
    let hint = match bid {
        BuiltinId::Keys => None,
        _ => list_of(c, expected),
    };
    let actual = check_expression(c, frame, hint, subject, depth);
    let element = match c.types.data(actual) {
        Some(TypeData::List(element)) => Some(element),
        _ => None,
    };
    let string = primitive_type(c, "string");
    let index = primitive_type(c, "i32");
    let (accepted, wanted) = match bid {
        BuiltinId::Push | BuiltinId::SetAt => (element.is_some(), "a list"),
        BuiltinId::Sort => (element.is_some(), "a list"),
        BuiltinId::Slice | BuiltinId::Reverse => {
            (element.is_some() || actual == string, "a string or a list")
        }
        _ => (
            matches!(c.types.data(actual), Some(TypeData::Record(_))),
            "a record",
        ),
    };
    let suppressed = c.types.is_error(actual);
    if !accepted && !suppressed {
        let span = expr_span(c, subject);
        report(c, "T001", format!("builtin {name} expects {wanted}"), span);
    }
    let value = element.unwrap_or_else(|| error_type(c));
    let rest = match bid {
        BuiltinId::Push => vec![value],
        BuiltinId::SetAt => vec![index, value],
        BuiltinId::Slice => vec![index, index],
        _ => Vec::new(),
    };
    for (&argument, param) in args.iter().skip(1).zip(rest) {
        let got = check_expression(c, frame, Some(param), argument, depth);
        if !assignable(c, param, got) {
            let span = expr_span(c, argument);
            report_mismatch(c, param, got, argument, span, "argument");
        }
    }
    if !accepted || suppressed {
        return error_type(c);
    }
    match bid {
        BuiltinId::Keys => intern_list(c, string),
        BuiltinId::Sort => {
            let orderable =
                c.types.is_numeric(value) || value == string || c.types.contains_error(value, 0);
            if orderable {
                actual
            } else {
                let span = expr_span(c, subject);
                report(
                    c,
                    "T003",
                    "sort orders i32, i64, f64 or string elements".to_string(),
                    span,
                );
                error_type(c)
            }
        }
        _ => actual,
    }
}

/// The list type an expected result asks for, if it asks for one.
pub(super) fn list_of(c: &Checker, expected: Option<TypeId>) -> Option<TypeId> {
    let expected = expected?;
    let list = c.types.underlying_optional(expected).unwrap_or(expected);
    matches!(c.types.data(list), Some(TypeData::List(_))).then_some(list)
}
