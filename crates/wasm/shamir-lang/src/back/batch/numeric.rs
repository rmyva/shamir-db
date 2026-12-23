//! Runtime cell construction for the numeric batch lowering.
//!
//! Every builder appends instructions to the current block and returns the
//! InstId of the resulting cell pointer (or value). All operands are
//! same-block and strictly earlier by construction.

use crate::api::Span;
use crate::back::ir::{cell_tag, InstId, InstKind, IrError};
use crate::back::lower::LowerCtx;

/// A static STRING cell for `text` -> cell pointer.
pub(crate) fn static_str_cell(
    ctx: &mut LowerCtx,
    span: Span,
    text: &str,
) -> Result<InstId, IrError> {
    let (length, address) = ctx.builder.static_text(text.as_bytes())?;
    let cell = ctx.builder.static_cell(cell_tag::STRING, length, address)?;
    ctx.builder.append(InstKind::StaticCell(cell), span)
}

/// A static I64 cell -> cell pointer.
pub(crate) fn static_i64_cell(
    ctx: &mut LowerCtx,
    span: Span,
    value: i64,
) -> Result<InstId, IrError> {
    let cell = ctx.builder.static_cell(cell_tag::I64, 0, value as u64)?;
    ctx.builder.append(InstKind::StaticCell(cell), span)
}

/// Boxes an I64 value into a fresh heap I64 cell.
pub(crate) fn i64_cell_of(
    ctx: &mut LowerCtx,
    span: Span,
    value: InstId,
) -> Result<InstId, IrError> {
    ctx.builder.append(InstKind::CellAllocI64(value), span)
}

/// A fresh LIST cell over a contiguous copy of `items`.
pub(crate) fn list_cells(
    ctx: &mut LowerCtx,
    span: Span,
    items: &[InstId],
) -> Result<InstId, IrError> {
    let count = i32::try_from(items.len())
        .map_err(|_| IrError::Internal("lower: list cell count overflow"))?;
    let count_inst = ctx.builder.append(InstKind::ConstI32(count), span)?;
    let region = ctx.builder.append(InstKind::CellsAlloc(count_inst), span)?;
    for (position, item) in items.iter().enumerate() {
        let index = i32::try_from(position)
            .map_err(|_| IrError::Internal("lower: list cell index overflow"))?;
        let index_inst = ctx.builder.append(InstKind::ConstI32(index), span)?;
        let dest = ctx.builder.append(
            InstKind::CellSlot {
                base: region,
                index: index_inst,
            },
            span,
        )?;
        ctx.builder.append(
            InstKind::CellCopyTo {
                dest,
                source: *item,
            },
            span,
        )?;
    }
    list_cell_of(ctx, span, region, count)
}

/// A fresh DYNAMIC_MAP cell over the contiguous `pairs` (key cell, value
/// cell) in wire order.
pub(crate) fn dynamic_map(
    ctx: &mut LowerCtx,
    span: Span,
    pairs: &[(InstId, InstId)],
) -> Result<InstId, IrError> {
    let count = i32::try_from(pairs.len())
        .map_err(|_| IrError::Internal("lower: map pair count overflow"))?;
    let doubled = ctx
        .builder
        .append(InstKind::ConstI32(count.saturating_mul(2)), span)?;
    let region = ctx.builder.append(InstKind::CellsAlloc(doubled), span)?;
    for (position, (key, value)) in pairs.iter().enumerate() {
        for (offset, cell) in [(0, *key), (1, *value)] {
            let index = i32::try_from(position * 2 + offset)
                .map_err(|_| IrError::Internal("lower: map pair index overflow"))?;
            let index_inst = ctx.builder.append(InstKind::ConstI32(index), span)?;
            let dest = ctx.builder.append(
                InstKind::CellSlot {
                    base: region,
                    index: index_inst,
                },
                span,
            )?;
            ctx.builder
                .append(InstKind::CellCopyTo { dest, source: cell }, span)?;
        }
    }
    map_cell_of(ctx, span, region, count)
}

/// Boxes the I32 list region as a LIST cell (aux = count, payload = region).
fn list_cell_of(
    ctx: &mut LowerCtx,
    span: Span,
    region: InstId,
    count: i32,
) -> Result<InstId, IrError> {
    let cell = ctx.builder.append(
        InstKind::CellAlloc {
            tag: cell_tag::LIST,
        },
        span,
    )?;
    let aux = ctx.builder.append(InstKind::ConstI32(count), span)?;
    ctx.builder
        .append(InstKind::CellStoreAux { cell, value: aux }, span)?;
    let payload = ctx.builder.append(InstKind::SExtend64(region), span)?;
    ctx.builder.append(
        InstKind::CellStorePayload {
            cell,
            value: payload,
        },
        span,
    )?;
    Ok(cell)
}

/// Boxes the I32 pairs region as a DYNAMIC_MAP cell (aux = pair count).
fn map_cell_of(
    ctx: &mut LowerCtx,
    span: Span,
    region: InstId,
    count: i32,
) -> Result<InstId, IrError> {
    let cell = ctx.builder.append(
        InstKind::CellAlloc {
            tag: cell_tag::DYNAMIC_MAP,
        },
        span,
    )?;
    let aux = ctx.builder.append(InstKind::ConstI32(count), span)?;
    ctx.builder
        .append(InstKind::CellStoreAux { cell, value: aux }, span)?;
    let payload = ctx.builder.append(InstKind::SExtend64(region), span)?;
    ctx.builder.append(
        InstKind::CellStorePayload {
            cell,
            value: payload,
        },
        span,
    )?;
    Ok(cell)
}

/// Wraps a language value cell as a numeric FilterValue cell.
pub(crate) fn filter_value_cell(
    ctx: &mut LowerCtx,
    span: Span,
    value: InstId,
) -> Result<InstId, IrError> {
    ctx.builder.append(InstKind::ToFilterValue { value }, span)
}

/// The one-segment IdPath list `[FieldId(name)]` of a field name.
pub(crate) fn id_path(ctx: &mut LowerCtx, span: Span, field_name: &str) -> Result<InstId, IrError> {
    let name_cell = static_str_cell(ctx, span, field_name)?;
    let field_id = ctx
        .builder
        .append(InstKind::FieldIdOf { name: name_cell }, span)?;
    let field_id_cell = i64_cell_of(ctx, span, field_id)?;
    list_cells(ctx, span, &[field_id_cell])
}

/// `Filter::Eq` over the canonical field id of `field_name`.
pub(crate) fn eq_filter(
    ctx: &mut LowerCtx,
    span: Span,
    field_name: &str,
    value_cell: InstId,
) -> Result<InstId, IrError> {
    let target = id_path(ctx, span, field_name)?;
    let filter_value = ctx
        .builder
        .append(InstKind::ToFilterValue { value: value_cell }, span)?;
    let key0 = static_i64_cell(ctx, span, 0)?;
    let key1 = static_i64_cell(ctx, span, 1)?;
    let payload = dynamic_map(ctx, span, &[(key0, target), (key1, filter_value)])?;
    let outer_key = static_i64_cell(ctx, span, 0)?;
    dynamic_map(ctx, span, &[(outer_key, payload)])
}

/// `Filter::And` over the given filter cells.
pub(crate) fn and_filter(
    ctx: &mut LowerCtx,
    span: Span,
    filters: &[InstId],
) -> Result<InstId, IrError> {
    let list = list_cells(ctx, span, filters)?;
    let payload_key = static_i64_cell(ctx, span, 0)?;
    let payload = dynamic_map(ctx, span, &[(payload_key, list)])?;
    let outer_key = static_i64_cell(ctx, span, 19)?;
    dynamic_map(ctx, span, &[(outer_key, payload)])
}

/// `Filter::ValueCompare` (`cmp` is a ValueCompareOp index: Eq=0..Lte=5).
pub(crate) fn value_compare_filter(
    ctx: &mut LowerCtx,
    span: Span,
    left: InstId,
    cmp_index: i64,
    right: InstId,
) -> Result<InstId, IrError> {
    let raw = ctx.builder.append(InstKind::ConstI64(cmp_index), span)?;
    let cmp = i64_cell_of(ctx, span, raw)?;
    let key0 = static_i64_cell(ctx, span, 0)?;
    let key1 = static_i64_cell(ctx, span, 1)?;
    let key2 = static_i64_cell(ctx, span, 2)?;
    let payload = dynamic_map(ctx, span, &[(key0, left), (key1, cmp), (key2, right)])?;
    let outer_key = static_i64_cell(ctx, span, 23)?;
    dynamic_map(ctx, span, &[(outer_key, payload)])
}

/// `FilterValue::FnCall` (`{9: {0: call}}`); `args` are FilterValue cells and
/// the wire shape is `{9: {0: {1: {0: name, 1: args}}}}` when args exist and
/// `{9: {0: {0: name}}}` otherwise.
pub(crate) fn fn_call_value(
    ctx: &mut LowerCtx,
    span: Span,
    name: &str,
    args: &[InstId],
) -> Result<InstId, IrError> {
    let name_cell = static_str_cell(ctx, span, name)?;
    // Non-empty args serialize the call itself under `{1: ...}`; an empty
    // arg list serializes the plain `{0: name}` call map directly.
    let payload = if args.is_empty() {
        let call_key = static_i64_cell(ctx, span, 0)?;
        let call = dynamic_map(ctx, span, &[(call_key, name_cell)])?;
        let outer_key = static_i64_cell(ctx, span, 0)?;
        dynamic_map(ctx, span, &[(outer_key, call)])?
    } else {
        let args_list = list_cells(ctx, span, args)?;
        let call_key0 = static_i64_cell(ctx, span, 0)?;
        let call_key1 = static_i64_cell(ctx, span, 1)?;
        let call = dynamic_map(ctx, span, &[(call_key0, name_cell), (call_key1, args_list)])?;
        let wrapped_key = static_i64_cell(ctx, span, 1)?;
        let wrapped = dynamic_map(ctx, span, &[(wrapped_key, call)])?;
        let outer_key = static_i64_cell(ctx, span, 0)?;
        dynamic_map(ctx, span, &[(outer_key, wrapped)])?
    };
    let final_key = static_i64_cell(ctx, span, 9)?;
    dynamic_map(ctx, span, &[(final_key, payload)])
}

/// A string literal as a FilterValue cell.
pub(crate) fn filter_string_value(
    ctx: &mut LowerCtx,
    span: Span,
    value: &str,
) -> Result<InstId, IrError> {
    let cell = static_str_cell(ctx, span, value)?;
    filter_value_cell(ctx, span, cell)
}

/// An i64 literal as a FilterValue cell (`{2: v}`).
pub(crate) fn filter_int_value(
    ctx: &mut LowerCtx,
    span: Span,
    value: i64,
) -> Result<InstId, IrError> {
    let raw = ctx.builder.append(InstKind::ConstI64(value), span)?;
    let cell = i64_cell_of(ctx, span, raw)?;
    filter_value_cell(ctx, span, cell)
}

/// `FilterValue::QueryRef` (`{8: {0: op, 1: steps}}`): the operation slot of
/// `batch`/`alias_cell`, then `Index(index)` and `Field(field_name_cell)`
/// navigation steps.
pub(crate) fn query_ref_value(
    ctx: &mut LowerCtx,
    span: Span,
    batch: InstId,
    alias_cell: InstId,
    index_cell: InstId,
    field_name_cell: InstId,
) -> Result<InstId, IrError> {
    let op_slot = ctx.builder.append(
        InstKind::QuerySlot {
            batch,
            alias: alias_cell,
        },
        span,
    )?;
    let op_slot_cell = i64_cell_of(ctx, span, op_slot)?;
    let field_id = ctx.builder.append(
        InstKind::FieldIdOf {
            name: field_name_cell,
        },
        span,
    )?;
    let field_id_cell = i64_cell_of(ctx, span, field_id)?;
    let index_key = static_i64_cell(ctx, span, 1)?;
    let step_index = dynamic_map(ctx, span, &[(index_key, index_cell)])?;
    let field_key = static_i64_cell(ctx, span, 0)?;
    let step_field = dynamic_map(ctx, span, &[(field_key, field_id_cell)])?;
    let steps = list_cells(ctx, span, &[step_index, step_field])?;
    let ref_key0 = static_i64_cell(ctx, span, 0)?;
    let ref_key1 = static_i64_cell(ctx, span, 1)?;
    let refstep = dynamic_map(ctx, span, &[(ref_key0, op_slot_cell), (ref_key1, steps)])?;
    let outer_key = static_i64_cell(ctx, span, 8)?;
    dynamic_map(ctx, span, &[(outer_key, refstep)])
}
