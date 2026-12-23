//! Lowering of the sequence builtins and of the list cells they and the funclib
//! calls build.

use crate::api::Span;
use crate::back::ir::{cell_tag, GuestOp, InstId, InstKind, IrError, ValueKind};
use crate::front::ExprId;
use crate::sem::{BuiltinId, TypeData};

use super::super::super::ctx::LowerCtx;
use super::super::super::expr::lower_expr;
use super::super::super::stmt::{reload, spill};
use super::super::super::types::to_slot;

/// True iff `lower_sequence_builtin` lowers `builtin`.
pub(in crate::back::lower) fn is_sequence_builtin(builtin: BuiltinId) -> bool {
    matches!(
        builtin,
        BuiltinId::Push
            | BuiltinId::SetAt
            | BuiltinId::Slice
            | BuiltinId::Reverse
            | BuiltinId::Sort
            | BuiltinId::Keys
    )
}

/// Each argument is spilled to a local as soon as it is lowered (a later one
/// may open blocks) and all are reloaded in the block the last one ended in.
pub(in crate::back::lower) fn lower_sequence_builtin(
    ctx: &mut LowerCtx,
    builtin: BuiltinId,
    arguments: &[ExprId],
    span: Span,
) -> Result<InstId, IrError> {
    let subject = *arguments
        .first()
        .ok_or(IrError::Internal("lower: builtin arity mismatch"))?;
    let data = ctx.type_data(ctx.expr_type(subject)?)?;
    let mut slots = Vec::with_capacity(arguments.len());
    for (position, &argument) in arguments.iter().enumerate() {
        let value = lower_expr(ctx, argument)?;
        let argument_span = ctx.expr_span(argument);
        // an element is stored as a cell; indices stay raw
        let element = match builtin {
            BuiltinId::Push => position == 1,
            BuiltinId::SetAt => position == 2,
            _ => false,
        };
        let value = if element {
            to_slot(ctx, ctx.expr_type(argument)?, value, argument_span)?
        } else {
            value
        };
        slots.push(spill(ctx, value, ValueKind::I32, argument_span)?);
    }
    if builtin == BuiltinId::Keys {
        return lower_keys(ctx, data, span);
    }
    let mut args = Vec::with_capacity(slots.len());
    for slot in slots {
        args.push(reload(ctx, slot, span)?);
    }
    let op = match (builtin, data) {
        (BuiltinId::Push, TypeData::List(_)) => GuestOp::ListPush,
        (BuiltinId::SetAt, TypeData::List(_)) => GuestOp::ListSet,
        (BuiltinId::Slice, TypeData::String) => GuestOp::Slice,
        (BuiltinId::Slice, TypeData::List(_)) => GuestOp::ListSlice,
        (BuiltinId::Reverse, TypeData::String) => GuestOp::TextReverse,
        (BuiltinId::Reverse, TypeData::List(_)) => GuestOp::ListReverse,
        (BuiltinId::Sort, TypeData::List(element)) => match ctx.type_data(element)? {
            TypeData::I32 | TypeData::I64 => GuestOp::SortInt,
            TypeData::F64 => GuestOp::SortFloat,
            TypeData::String => GuestOp::SortText,
            _ => return Err(IrError::Internal("lower: sort of unordered elements")),
        },
        _ => return Err(IrError::Internal("lower: builtin on the wrong type")),
    };
    ctx.builder.append(InstKind::GuestOp { op, args }, span)
}

/// The field names of the record type, already in canonical order; the record
/// itself has been evaluated.
fn lower_keys(ctx: &mut LowerCtx, data: TypeData, span: Span) -> Result<InstId, IrError> {
    let TypeData::Record(index) = data else {
        return Err(IrError::Internal("lower: keys of a non-record"));
    };
    let names: Vec<String> = ctx
        .typed
        .types
        .record(index)
        .ok_or(IrError::Internal("lower: missing record shape"))?
        .fields
        .iter()
        .map(|(name, _)| name.clone())
        .collect();
    let mut cells = Vec::with_capacity(names.len());
    for name in names {
        let offset = ctx.builder.string_literal(name.into_bytes())?;
        cells.push(ctx.builder.append(InstKind::StaticCell(offset), span)?);
    }
    build_list(ctx, &cells, span)
}

/// A new list cell holding copies of `cells`, all of the current block.
pub(in crate::back::lower) fn build_list(
    ctx: &mut LowerCtx,
    cells: &[InstId],
    span: Span,
) -> Result<InstId, IrError> {
    let count =
        i32::try_from(cells.len()).map_err(|_| IrError::Internal("lower: list length overflow"))?;
    let length = ctx.builder.append(InstKind::ConstI32(count), span)?;
    let region = ctx.builder.append(InstKind::CellsAlloc(length), span)?;
    for (position, &source) in (0..count).zip(cells) {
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
    let list = ctx.builder.append(
        InstKind::CellAlloc {
            tag: cell_tag::LIST,
        },
        span,
    )?;
    ctx.builder.append(
        InstKind::CellStoreAux {
            cell: list,
            value: length,
        },
        span,
    )?;
    let payload = ctx.builder.append(InstKind::SExtend64(region), span)?;
    ctx.builder.append(
        InstKind::CellStorePayload {
            cell: list,
            value: payload,
        },
        span,
    )?;
    ctx.builder.append(InstKind::CellPass(list), span)
}
