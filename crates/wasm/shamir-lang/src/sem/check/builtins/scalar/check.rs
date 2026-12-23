use crate::api::Span;
use crate::front::ExprId;
use crate::sem::types::{TypeData, TypeId};

use super::super::super::pass::entry::{
    error_type, expr_span, intern_list, primitive_type, report, Checker,
};
use super::super::super::pass::expression::{assignable, check_expression, report_mismatch};
use super::super::super::pass::statement::FunctionFrame;
use super::{ScalarSignature, ScalarType, SCALAR_LEDGER, SCALAR_SIGNATURES};

/// Resolves `folder::name` to an enabled signature, or reports why not:
/// `N001` for an unknown folder or name, `N003` for a name not enabled.
pub(in crate::sem::check) fn resolve_scalar(
    c: &mut Checker,
    folder: &str,
    name: &str,
    span: Span,
) -> Option<&'static ScalarSignature> {
    let enabled = |signature: &&ScalarSignature| {
        signature
            .name
            .split_once('/')
            .is_some_and(|(left, right)| left == folder && right == name)
    };
    if let Some(signature) = SCALAR_SIGNATURES.iter().find(enabled) {
        return Some(signature);
    }
    let mut folder_known = false;
    for group in SCALAR_LEDGER.iter().filter(|group| group.folder == folder) {
        folder_known = true;
        if group.names.contains(&name) {
            let message = format!("builtin {folder}::{name} is not enabled: {}", group.reason);
            report(c, "N003", message, span);
            return None;
        }
    }
    let message = if folder_known {
        format!("unknown builtin {folder}::{name}")
    } else {
        format!("unknown builtin folder {folder}")
    };
    report(c, "N001", message, span);
    None
}

/// Checks arity and argument types of one resolved builtin call.
pub(in crate::sem::check) fn check_scalar_call(
    c: &mut Checker,
    frame: &mut FunctionFrame,
    signature: &ScalarSignature,
    call_span: Span,
    args: &[ExprId],
    depth: u32,
) -> TypeId {
    let fixed = signature.params.len();
    if args.len() < fixed || (!signature.variadic && args.len() != fixed) {
        let name = signature.name.replacen('/', "::", 1);
        let at_least = if signature.variadic { "at least " } else { "" };
        report(
            c,
            "T004",
            format!("builtin {name} expects {at_least}{fixed} arguments"),
            call_span,
        );
        for &argument in args {
            check_expression(c, frame, None, argument, depth);
        }
        return error_type(c);
    }
    // the type of the first `Number` argument
    let mut number = None;
    for (position, &argument) in args.iter().enumerate() {
        let Some(param) = signature.param(position) else {
            continue;
        };
        if param == ScalarType::Number && number.is_none() {
            let actual = check_expression(c, frame, None, argument, depth);
            number = Some(number_type(c, signature, argument, actual));
            continue;
        }
        let expected = match (param, number) {
            (ScalarType::Number, Some(number)) => number,
            _ => scalar_type_id(c, param),
        };
        let actual = check_expression(c, frame, Some(expected), argument, depth);
        if !assignable(c, expected, actual) {
            let span = expr_span(c, argument);
            report_mismatch(c, expected, actual, argument, span, "argument");
        }
    }
    match (signature.result, number) {
        (ScalarType::Number, Some(number)) => number,
        _ => scalar_type_id(c, signature.result),
    }
}

/// `actual` when it is a type a `Number` parameter takes, else `T003`.
fn number_type(
    c: &mut Checker,
    signature: &ScalarSignature,
    argument: ExprId,
    actual: TypeId,
) -> TypeId {
    let numeric = matches!(c.types.data(actual), Some(TypeData::I64 | TypeData::F64));
    if numeric || c.types.is_error(actual) {
        return actual;
    }
    let name = signature.name.replacen('/', "::", 1);
    let span = expr_span(c, argument);
    let message = format!("builtin {name} takes i64 or f64 values");
    report(c, "T003", message, span);
    error_type(c)
}

/// A `folder::name` outside a call position is not a value.
pub(in crate::sem::check) fn reject_scalar_value(
    c: &mut Checker,
    folder: &str,
    name: &str,
    span: Span,
) -> TypeId {
    report(
        c,
        "T004",
        format!("builtin {folder}::{name} must be called"),
        span,
    );
    error_type(c)
}

fn scalar_type_id(c: &mut Checker, kind: ScalarType) -> TypeId {
    let key = match kind {
        ScalarType::String => "string",
        // a `Number` takes its type from the call's first such argument
        ScalarType::I64 | ScalarType::Number => "i64",
        ScalarType::F64 => "f64",
        ScalarType::Bool => "bool",
        ScalarType::StringList => {
            let string = primitive_type(c, "string");
            return intern_list(c, string);
        }
    };
    primitive_type(c, key)
}
