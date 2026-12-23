//! A queued lambda as an IR function `(captures, parameters...) -> result`.
//! Its prologue reads the captured cells into locals of the types the source
//! function gave them.

use std::collections::BTreeMap;

use crate::back::ir::{InstKind, IrError, ValueKind};
use crate::front::ExprKind;

use super::super::super::ctx::{LowerCtx, PendingLambda};
use super::super::super::expr::{load_element, lower_expr};
use super::super::super::types::{convert, value_kind};

pub(in crate::back::lower) fn lower_lambda(
    ctx: &mut LowerCtx,
    lambda: PendingLambda,
) -> Result<(), IrError> {
    ctx.source = lambda.source;
    let span = ctx.expr_span(lambda.expr);
    let body = match ctx.module.expression(lambda.expr).map(|node| &node.kind) {
        Some(ExprKind::Lambda { body, .. }) => *body,
        _ => return Err(IrError::Internal("lower: queued a non-lambda")),
    };
    let result_ty = ctx.expr_type(lambda.expr)?;
    let result = value_kind(ctx.type_data(result_ty)?);

    let mut slot_map = BTreeMap::new();
    let mut params = vec![ValueKind::I32];
    for &slot in &lambda.parameters {
        let index = slot_index(params.len())?;
        let ty = ctx.source_slot_type(slot)?;
        params.push(value_kind(ctx.type_data(ty)?));
        slot_map.insert(slot, index);
    }
    let mut locals = Vec::with_capacity(lambda.captures.len());
    let mut captured = Vec::with_capacity(lambda.captures.len());
    for &slot in &lambda.captures {
        let local = slot_index(params.len() + locals.len())?;
        let ty = ctx.source_slot_type(slot)?;
        locals.push(value_kind(ctx.type_data(ty)?));
        slot_map.insert(slot, local);
        captured.push((local, ty));
    }
    ctx.slot_map = slot_map;
    ctx.loop_stack.clear();
    ctx.pending_exits.clear();
    ctx.pending_continues.clear();
    ctx.region_counter = 0;
    ctx.builder.begin_function(params, Some(result), locals)?;
    ctx.builder.open_block(None)?;
    for (position, (local, ty)) in (0i32..).zip(captured) {
        let index = ctx.builder.append(InstKind::ConstI32(position), span)?;
        let base = ctx.builder.append(InstKind::LocalGet(0), span)?;
        let cell = ctx
            .builder
            .append(InstKind::CellSlot { base, index }, span)?;
        load_element(ctx, cell, ty, span)?;
        ctx.builder.append(InstKind::LocalSet(local), span)?;
    }
    let value = lower_expr(ctx, body)?;
    let value = convert(ctx, result_ty, ctx.expr_type(body)?, value, span)?;
    ctx.builder.terminate_return(Some(value))?;
    ctx.builder.finish_function()?;
    ctx.projections.push((Vec::new(), None));
    ctx.lambda_recursive.push(lambda.recursive);
    ctx.lambda_sources.push(lambda.source);
    ctx.slot_map.clear();
    Ok(())
}

fn slot_index(position: usize) -> Result<u32, IrError> {
    u32::try_from(position).map_err(|_| IrError::Internal("lower: slot index overflow"))
}
