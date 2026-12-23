//! `map`, `filter`, `fold` and `sort_by`: the lambda is queued as a function
//! of its own, its captures are copied into one block, and a generated helper
//! calls it directly.

use crate::api::Span;
use crate::back::ir::{GuestOp, InstId, InstKind, IrError, ValueKind, ValueShape};
use crate::front::ExprId;
use crate::sem::{BuiltinId, TypeData};

use super::super::super::ctx::{LowerCtx, PendingLambda};
use super::super::super::expr::{load_element, lower_expr};
use super::super::super::stmt::{reload, spill};
use super::super::super::types::{convert, to_slot};

/// True iff `lower_combinator` lowers `builtin`.
pub(in crate::back::lower) fn is_combinator(builtin: BuiltinId) -> bool {
    matches!(
        builtin,
        BuiltinId::Map | BuiltinId::Filter | BuiltinId::Fold | BuiltinId::SortBy
    )
}

pub(in crate::back::lower) fn lower_combinator(
    ctx: &mut LowerCtx,
    builtin: BuiltinId,
    arguments: &[ExprId],
    span: Span,
) -> Result<InstId, IrError> {
    let (Some(&subject), Some(&lambda)) = (arguments.first(), arguments.last()) else {
        return Err(IrError::Internal("lower: combinator arity mismatch"));
    };
    let TypeData::List(element_ty) = ctx.type_data(ctx.expr_type(subject)?)? else {
        return Err(IrError::Internal("lower: combinator over a non-list"));
    };
    let element = shape_of(ctx.type_data(element_ty)?);
    // the lambda is typed with its result, the accumulator type of a fold
    let result_ty = ctx.expr_type(lambda)?;
    let result = shape_of(ctx.type_data(result_ty)?);

    let list = lower_expr(ctx, subject)?;
    let list_slot = spill(ctx, list, ValueKind::I32, ctx.expr_span(subject))?;
    let initial_slot = match arguments {
        [_, initial, _] if builtin == BuiltinId::Fold => {
            let initial = *initial;
            let initial_span = ctx.expr_span(initial);
            let value = lower_expr(ctx, initial)?;
            let value = convert(ctx, result_ty, ctx.expr_type(initial)?, value, initial_span)?;
            let boxed = to_slot(ctx, result_ty, value, initial_span)?;
            Some(spill(ctx, boxed, ValueKind::I32, initial_span)?)
        }
        _ => None,
    };

    // every operand is reloaded or built in the block the arguments ended in
    let mut args = vec![reload(ctx, list_slot, span)?];
    if let Some(slot) = initial_slot {
        args.push(reload(ctx, slot, span)?);
    }
    let (index, captures) = queue(ctx, lambda)?;
    args.push(build_captures(ctx, &captures, span)?);
    let op = match builtin {
        BuiltinId::Map => GuestOp::Map {
            lambda: index,
            element,
            result,
        },
        BuiltinId::Filter => GuestOp::Filter {
            lambda: index,
            element,
        },
        BuiltinId::Fold => GuestOp::Fold {
            lambda: index,
            element,
            acc: result,
        },
        BuiltinId::SortBy => GuestOp::SortBy {
            lambda: index,
            element,
        },
        _ => return Err(IrError::Internal("lower: not a combinator")),
    };
    let root = ctx.builder.append(InstKind::GuestOp { op, args }, span)?;
    if builtin == BuiltinId::Fold {
        load_element(ctx, root, result_ty, span)
    } else {
        Ok(root)
    }
}

/// Queues the lambda for lowering: its function index and captured slots.
fn queue(ctx: &mut LowerCtx, lambda: ExprId) -> Result<(u32, Vec<u32>), IrError> {
    let info = ctx
        .typed
        .lambdas
        .get(lambda.0 as usize)
        .and_then(Clone::clone)
        .ok_or(IrError::Internal("lower: missing lambda bindings"))?;
    let index = ctx.next_lambda;
    ctx.next_lambda = index
        .checked_add(1)
        .ok_or(IrError::Internal("lower: function index overflow"))?;
    let recursive = ctx
        .typed
        .recursive
        .get(ctx.source.0 as usize)
        .copied()
        .unwrap_or(false);
    ctx.pending_lambdas.push_back(PendingLambda {
        expr: lambda,
        source: ctx.source,
        parameters: info.parameters,
        captures: info.captures.clone(),
        recursive,
    });
    Ok((index, info.captures))
}

/// One cell per captured slot, in capture order; 0 when nothing is captured.
fn build_captures(ctx: &mut LowerCtx, captures: &[u32], span: Span) -> Result<InstId, IrError> {
    if captures.is_empty() {
        return ctx.builder.append(InstKind::ConstI32(0), span);
    }
    let count = i32::try_from(captures.len())
        .map_err(|_| IrError::Internal("lower: capture count overflow"))?;
    let length = ctx.builder.append(InstKind::ConstI32(count), span)?;
    let region = ctx.builder.append(InstKind::CellsAlloc(length), span)?;
    for (position, &slot) in (0..count).zip(captures) {
        let ty = ctx.source_slot_type(slot)?;
        let local = ctx.local_slot(slot);
        let value = ctx.builder.append(InstKind::LocalGet(local), span)?;
        let source = to_slot(ctx, ty, value, span)?;
        let index = ctx.builder.append(InstKind::ConstI32(position), span)?;
        let dest = ctx.builder.append(
            InstKind::CellSlot {
                base: region,
                index,
            },
            span,
        )?;
        ctx.builder
            .append(InstKind::CellCopyTo { dest, source }, span)?;
    }
    Ok(region)
}

fn shape_of(data: TypeData) -> ValueShape {
    match data {
        TypeData::I32 => ValueShape::I32,
        TypeData::I64 => ValueShape::I64,
        TypeData::Bool => ValueShape::Bool,
        TypeData::F64 => ValueShape::F64,
        _ => ValueShape::Cell,
    }
}
