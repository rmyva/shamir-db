//! Lowering of `+` and string indexing.

use crate::api::Span;
use crate::back::ir::{GuestOp, InstId, InstKind, IrError, ValueKind};
use crate::front::ExprId;
use crate::sem::TypeData;

use super::super::super::ctx::LowerCtx;
use super::super::super::expr::lower_expr;
use super::super::super::stmt::{opens_blocks, reload, spill};

/// `left + right` over two already lowered operands of the current block, of
/// the string, bytes or list type `data`.
pub(in crate::back::lower) fn lower_concat(
    ctx: &mut LowerCtx,
    data: TypeData,
    left: InstId,
    right: InstId,
    span: Span,
) -> Result<InstId, IrError> {
    let op = if matches!(data, TypeData::List(_)) {
        GuestOp::ListJoin
    } else {
        GuestOp::Concat
    };
    let args = vec![left, right];
    ctx.builder.append(InstKind::GuestOp { op, args }, span)
}

/// `value[index]` of a string.
pub(in crate::back::lower) fn lower_char_at(
    ctx: &mut LowerCtx,
    target: ExprId,
    index: ExprId,
    span: Span,
) -> Result<InstId, IrError> {
    let value = lower_expr(ctx, target)?;
    // The index may open new blocks; both operands must share one block.
    let value_slot = if opens_blocks(ctx, index) {
        Some(spill(ctx, value, ValueKind::I32, span)?)
    } else {
        None
    };
    let index = lower_expr(ctx, index)?;
    let value = match value_slot {
        Some(slot) => reload(ctx, slot, span)?,
        None => value,
    };
    let args = vec![value, index];
    ctx.builder.append(
        InstKind::GuestOp {
            op: GuestOp::CharAt,
            args,
        },
        span,
    )
}
