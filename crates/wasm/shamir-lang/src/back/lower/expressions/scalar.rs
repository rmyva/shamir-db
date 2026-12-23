//! Lowering of a qualified funclib call: the arguments become a list cell.

use crate::api::Span;
use crate::back::ir::{InstId, InstKind, IrError, ValueKind};
use crate::front::ExprId;
use crate::sem::ScalarSignature;

use super::super::ctx::LowerCtx;
use super::super::expr::{load_element, lower_expr};
use super::super::stmt::{reload, spill};
use super::super::types::{is_scalar, node_for, to_slot};
use super::sequence::build_list;

pub(in crate::back::lower) fn lower_scalar_call(
    ctx: &mut LowerCtx,
    id: ExprId,
    signature: &ScalarSignature,
    arguments: &[ExprId],
    span: Span,
) -> Result<InstId, IrError> {
    let fixed = signature.params.len();
    if arguments.len() < fixed || (!signature.variadic && arguments.len() != fixed) {
        return Err(IrError::Internal("lower: scalar-call arity mismatch"));
    }
    // A later argument may open blocks: keep each boxed value in a local and
    // build the list where the last argument ended.
    let mut slots = Vec::with_capacity(arguments.len());
    for argument in arguments {
        let value = lower_expr(ctx, *argument)?;
        let argument_span = ctx.expr_span(*argument);
        let boxed = to_slot(ctx, ctx.expr_type(*argument)?, value, argument_span)?;
        slots.push(spill(ctx, boxed, ValueKind::I32, argument_span)?);
    }
    let mut cells = Vec::with_capacity(slots.len());
    for slot in slots {
        cells.push(reload(ctx, slot, span)?);
    }
    let args = build_list(ctx, &cells, span)?;
    let name_offset = ctx
        .builder
        .string_literal(signature.name.as_bytes().to_vec())?;
    let name = ctx
        .builder
        .append(InstKind::StaticCell(name_offset), span)?;
    let result_ty = ctx.expr_type(id)?;
    let result = node_for(
        ctx.typed,
        result_ty,
        &mut ctx.type_nodes,
        ctx.limits.max_type_depth,
    )?;
    let root = ctx
        .builder
        .append(InstKind::ScalarCall { name, args, result }, span)?;
    if is_scalar(ctx.type_data(result_ty)?) {
        load_element(ctx, root, result_ty, span)
    } else {
        Ok(root)
    }
}
