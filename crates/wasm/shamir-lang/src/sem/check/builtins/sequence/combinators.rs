//! `map`, `filter`, `fold` and `sort_by`: the only places a lambda is a value.
//! A lambda takes its parameter types from the builtin and its body is checked
//! in the enclosing function, one level deeper.

use crate::api::Span;
use crate::front::{ExprId, ExprKind, LambdaParameter};
use crate::sem::effects::{builtin_name, BuiltinId};
use crate::sem::tables::TypedLocal;
use crate::sem::types::{TypeData, TypeId};

use super::super::super::pass::entry::{
    error_type, expr_span, intern_list, primitive_type, report, Checker,
};
use super::super::super::pass::expression::{assignable, check_expression, report_mismatch};
use super::super::super::pass::statement::FunctionFrame;
use super::calls::list_of;

/// A lambda anywhere else than an argument of these four builtins is `T001`.
pub(in crate::sem::check) fn reject_lambda(c: &mut Checker, span: Span) -> TypeId {
    report(
        c,
        "T001",
        "a lambda is only a direct argument of map, filter, fold or sort_by".to_string(),
        span,
    );
    error_type(c)
}

/// `map(list, |x| y)`, `filter(list, |x| bool)`, `fold(list, init, |acc, x|
/// acc)` and `sort_by(list, |a, b| i32)`.
pub(in crate::sem::check::builtins) fn check_combinator(
    c: &mut Checker,
    frame: &mut FunctionFrame,
    bid: BuiltinId,
    call_span: Span,
    args: &[ExprId],
    expected: Option<TypeId>,
    depth: u32,
) -> TypeId {
    let name = builtin_name(bid);
    let arity = if bid == BuiltinId::Fold { 3 } else { 2 };
    let (subject, lambda) = match (args.first(), args.last()) {
        (Some(&subject), Some(&lambda)) if args.len() == arity => (subject, lambda),
        _ => {
            report(
                c,
                "T004",
                format!("builtin {name} expects {arity} arguments"),
                call_span,
            );
            for &argument in args {
                if !is_lambda(c, argument) {
                    check_expression(c, frame, None, argument, depth);
                }
            }
            return error_type(c);
        }
    };
    let hint = match bid {
        BuiltinId::Filter | BuiltinId::SortBy => list_of(c, expected),
        _ => None,
    };
    let list = check_expression(c, frame, hint, subject, depth);
    let element = match c.types.data(list) {
        Some(TypeData::List(element)) => element,
        Some(TypeData::Error) => error_type(c),
        _ => {
            let span = expr_span(c, subject);
            report(c, "T001", format!("builtin {name} expects a list"), span);
            error_type(c)
        }
    };
    let accumulator = match args.get(1) {
        Some(&init) if bid == BuiltinId::Fold => {
            Some(check_initial(c, frame, expected, init, depth))
        }
        _ => None,
    };
    let (params, body_hint) = match (bid, accumulator) {
        (BuiltinId::Map, _) => {
            let produced = list_of(c, expected).and_then(|ty| match c.types.data(ty) {
                Some(TypeData::List(produced)) => Some(produced),
                _ => None,
            });
            (vec![element], produced)
        }
        (BuiltinId::Filter, _) => (vec![element], Some(primitive_type(c, "bool"))),
        (BuiltinId::Fold, Some(acc)) => (vec![acc, element], Some(acc)),
        _ => (vec![element, element], Some(primitive_type(c, "i32"))),
    };
    let Some(body) = check_lambda(c, frame, name, lambda, &params, body_hint, depth) else {
        return error_type(c);
    };
    if c.types.is_error(element) || c.types.is_error(body) {
        return error_type(c);
    }
    match bid {
        BuiltinId::Map => {
            let produced = body_hint.unwrap_or(body);
            if c.types.is_null_type(produced) || c.types.is_opaque(produced) {
                let span = expr_span(c, lambda);
                let message = "map cannot build a list of this type".to_string();
                report(c, "T001", message, span);
                return error_type(c);
            }
            intern_list(c, produced)
        }
        BuiltinId::Fold => accumulator.unwrap_or(body),
        _ => list,
    }
}

/// The accumulator type of `fold`: the expected result when the initial value
/// fits it (so `null` or a literal can start an optional or a narrow one),
/// else the initial value's own type.
fn check_initial(
    c: &mut Checker,
    frame: &mut FunctionFrame,
    expected: Option<TypeId>,
    init: ExprId,
    depth: u32,
) -> TypeId {
    let expected = expected.filter(|ty| !c.types.is_error(*ty));
    let actual = check_expression(c, frame, expected, init, depth);
    match expected {
        Some(ty) if assignable(c, ty, actual) => ty,
        _ if c.types.is_null_type(actual) => {
            let span = expr_span(c, init);
            let message = "fold needs an initial value with a type".to_string();
            report(c, "T001", message, span);
            error_type(c)
        }
        _ => actual,
    }
}

/// Binds the parameters of the lambda at `lambda` and checks its body; the
/// body type, or `None` when the argument is not a fitting lambda.
fn check_lambda(
    c: &mut Checker,
    frame: &mut FunctionFrame,
    name: &str,
    lambda: ExprId,
    params: &[TypeId],
    body_hint: Option<TypeId>,
    depth: u32,
) -> Option<TypeId> {
    let span = expr_span(c, lambda);
    let (parameters, body) = match c.module.expression(lambda).map(|node| node.kind.clone()) {
        Some(ExprKind::Lambda { parameters, body }) => (parameters, body),
        _ => {
            check_expression(c, frame, None, lambda, depth);
            report(c, "T001", format!("builtin {name} expects a lambda"), span);
            return None;
        }
    };
    if parameters.len() != params.len() {
        let plural = if params.len() == 1 {
            "parameter"
        } else {
            "parameters"
        };
        report(
            c,
            "T004",
            format!("builtin {name} takes a lambda of {} {plural}", params.len()),
            span,
        );
        return None;
    }
    bind_parameters(c, frame, lambda, &parameters, params);
    frame.lambda_depth = frame.lambda_depth.saturating_add(1);
    let actual = check_expression(c, frame, body_hint, body, depth.saturating_add(1));
    frame.lambda_depth = frame.lambda_depth.saturating_sub(1);
    if let Some(wanted) = body_hint {
        if !assignable(c, wanted, actual) {
            let body_span = expr_span(c, body);
            report_mismatch(c, wanted, actual, body, body_span, "lambda result");
        }
    }
    record_lambda_type(c, lambda, body_hint.unwrap_or(actual));
    Some(actual)
}

fn bind_parameters(
    c: &mut Checker,
    frame: &mut FunctionFrame,
    lambda: ExprId,
    parameters: &[LambdaParameter],
    params: &[TypeId],
) {
    let slots = match c.lambdas.get(lambda.0 as usize).and_then(Option::as_ref) {
        Some(info) => info.parameters.clone(),
        None => return,
    };
    for ((&slot, parameter), &ty) in slots.iter().zip(parameters).zip(params) {
        if let Some(local) = frame.local_types.get_mut(slot as usize) {
            *local = ty;
        }
        frame.lambda_locals.insert(
            slot,
            TypedLocal {
                slot,
                name: parameter.name.clone(),
                ty,
                mutable: false,
                span: parameter.span,
            },
        );
    }
}

/// The lambda expression is typed with its result, which lowering reads.
fn record_lambda_type(c: &mut Checker, lambda: ExprId, ty: TypeId) {
    if let Some(slot) = c.expr_types.get_mut(lambda.0 as usize) {
        *slot = Some(ty);
    }
}

fn is_lambda(c: &Checker, expr: ExprId) -> bool {
    matches!(
        c.module.expression(expr).map(|node| &node.kind),
        Some(ExprKind::Lambda { .. })
    )
}
