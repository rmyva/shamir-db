//! Lowering of the typed builder intrinsics: `batch`, `batch_tx`, `batch_id`,
//! `batch_read`, `batch_insert`, `batch_update`, `batch_delete`, `request`,
//! `db_execute`, `response_rows`, `response_inserted` and `response_affected`.
//!
//! Every argument is lowered, boxed to a cell pointer and spilled into a
//! fresh local (a later argument may open blocks), then reloaded in the
//! block the lowering ends in. The plan values are the in-memory `Batch`
//! cell (tag 11) whose plan root encodes as the numeric `BatchRequest`, so
//! `request` is the identity and `db_execute` encodes the plan as it is.

use crate::api::Span;
use crate::back::batch::guard_cell;
use crate::back::batch::numeric::{
    and_filter, dynamic_map, eq_filter, i64_cell_of, list_cells, query_ref_value, static_i64_cell,
};
use crate::back::batch::template::BatchStatics;
use crate::back::ir::{InstId, InstKind, IrError, ValueKind};
use crate::back::lower::{lower_expr, result_node, to_slot, LowerCtx};
use crate::front::{ExprId, ExprKind};
use crate::sem::{BuiltinId, TypeData, TypeId};

/// True iff `builtin` belongs to the typed builder family.
pub(crate) fn is_batch_builtin(builtin: BuiltinId) -> bool {
    matches!(
        builtin,
        BuiltinId::Batch
            | BuiltinId::BatchTx
            | BuiltinId::BatchId
            | BuiltinId::BatchRead
            | BuiltinId::BatchInsert
            | BuiltinId::BatchUpdate
            | BuiltinId::BatchDelete
            | BuiltinId::Request
            | BuiltinId::DbExecute
            | BuiltinId::ResponseRows
            | BuiltinId::ResponseInserted
            | BuiltinId::ResponseAffected
    )
}

/// Lowers one typed builder call; the checker guarantees arities and types.
pub(crate) fn lower_batch_builtin(
    ctx: &mut LowerCtx,
    id: ExprId,
    builtin: BuiltinId,
    arguments: &[ExprId],
    span: Span,
) -> Result<InstId, IrError> {
    if ctx.batch_statics.is_none() {
        let statics = BatchStatics::bake(&mut ctx.builder)?;
        ctx.batch_statics = Some(statics);
    }
    let mut slots = Vec::with_capacity(arguments.len());
    let mut types = Vec::with_capacity(arguments.len());
    for &argument in arguments {
        let value = lower_expr(ctx, argument)?;
        let ty = ctx.expr_type(argument)?;
        let argument_span = ctx.expr_span(argument);
        let boxed = to_slot(ctx, ty, value, argument_span)?;
        // LocalSet reads the immediately preceding instruction: re-yield the
        // boxed cell pointer so it is that instruction.
        ctx.builder
            .append(InstKind::CellPass(boxed), argument_span)?;
        let slot = ctx.builder.declare_local(ValueKind::I32)?;
        ctx.builder
            .append(InstKind::LocalSet(slot), argument_span)?;
        slots.push(slot);
        types.push(ty);
    }
    let mut args = Vec::with_capacity(slots.len());
    for slot in slots {
        args.push(ctx.builder.append(InstKind::LocalGet(slot), span)?);
    }
    let arg = |position: usize| -> Result<InstId, IrError> {
        args.get(position)
            .copied()
            .ok_or(IrError::Internal("lower: builder intrinsic arity mismatch"))
    };
    let markers = ctx
        .typed
        .reference_sinks
        .get(id.0 as usize)
        .cloned()
        .unwrap_or_default();
    if markers.iter().any(|marker| marker.transactional) {
        ctx.builder.mark_transactional();
    }
    match builtin {
        BuiltinId::Batch => {
            let batch_cell = statics(ctx)?.batch_cell;
            ctx.builder.append(InstKind::StaticCell(batch_cell), span)
        }
        BuiltinId::BatchTx => {
            ctx.builder.mark_transactional();
            let statics = ctx
                .batch_statics
                .as_mut()
                .ok_or(IrError::Internal("lower: missing builder templates"))?;
            let batch_cell = statics.transactional_batch_cell(&mut ctx.builder)?;
            ctx.builder.append(InstKind::StaticCell(batch_cell), span)
        }
        BuiltinId::BatchId => ctx.builder.append(
            InstKind::BatchId {
                batch: arg(0)?,
                id: arg(1)?,
            },
            span,
        ),
        BuiltinId::Request => ctx.builder.append(InstKind::CellPass(arg(0)?), span),
        BuiltinId::DbExecute => ctx
            .builder
            .append(InstKind::DbExecute { request: arg(0)? }, span),
        BuiltinId::ResponseRows | BuiltinId::ResponseInserted => {
            let result_ty = ctx.expr_type(id)?;
            let result = result_node(ctx, result_ty)?;
            ctx.builder.append(
                InstKind::ResponseGet {
                    response: arg(0)?,
                    alias: arg(1)?,
                    result,
                },
                span,
            )
        }
        BuiltinId::BatchRead => {
            let filter_ty = *types
                .get(3)
                .ok_or(IrError::Internal("lower: builder intrinsic arity mismatch"))?;
            let guard = guard_of(ctx, arg(0)?, &markers, span)?;
            let transactional = markers.iter().any(|marker| marker.transactional);
            let entry = read_entry(ctx, arg(2)?, arg(3)?, filter_ty, guard, transactional, span)?;
            ctx.builder.append(
                InstKind::BatchAppend {
                    batch: arg(0)?,
                    alias: arg(1)?,
                    entry,
                },
                span,
            )
        }
        BuiltinId::BatchInsert => {
            let guard = guard_of(ctx, arg(0)?, &markers, span)?;
            let transactional = markers.iter().any(|marker| marker.transactional);
            let entry = insert_entry(ctx, arg(2)?, arg(3)?, guard, transactional, span)?;
            ctx.builder.append(
                InstKind::BatchAppend {
                    batch: arg(0)?,
                    alias: arg(1)?,
                    entry,
                },
                span,
            )
        }
        BuiltinId::BatchUpdate => {
            let filter_ty = *types
                .get(3)
                .ok_or(IrError::Internal("lower: builder intrinsic arity mismatch"))?;
            let filter = read_filter(ctx, arg(3)?, filter_ty, span)?.ok_or(IrError::Internal(
                "lower: mutation predicate unexpectedly has no filter",
            ))?;
            let entry = update_entry(ctx, arg(2)?, filter, arg(4)?, span)?;
            ctx.builder.append(
                InstKind::BatchAppend {
                    batch: arg(0)?,
                    alias: arg(1)?,
                    entry,
                },
                span,
            )
        }
        BuiltinId::BatchDelete => {
            let filter_ty = *types
                .get(3)
                .ok_or(IrError::Internal("lower: builder intrinsic arity mismatch"))?;
            let filter = read_filter(ctx, arg(3)?, filter_ty, span)?.ok_or(IrError::Internal(
                "lower: mutation predicate unexpectedly has no filter",
            ))?;
            let entry = delete_entry(ctx, arg(2)?, filter, span)?;
            ctx.builder.append(
                InstKind::BatchAppend {
                    batch: arg(0)?,
                    alias: arg(1)?,
                    entry,
                },
                span,
            )
        }
        BuiltinId::ResponseAffected => ctx.builder.append(
            InstKind::ResponseAffected {
                response: arg(0)?,
                alias: arg(1)?,
            },
            span,
        ),
        _ => Err(IrError::Internal("lower: not a builder intrinsic")),
    }
}

fn statics<'a>(ctx: &'a LowerCtx) -> Result<&'a BatchStatics, IrError> {
    ctx.batch_statics
        .as_ref()
        .ok_or(IrError::Internal("lower: missing builder templates"))
}

/// The guard filter of a reference sink, or `None` without markers.
fn guard_of(
    ctx: &mut LowerCtx,
    batch: InstId,
    markers: &[crate::sem::ReferenceMarker],
    span: Span,
) -> Result<Option<InstId>, IrError> {
    if markers.is_empty() {
        return Ok(None);
    }
    let guard = guard_cell(ctx, batch, markers, span)?;
    ctx.builder.mark_reference_guard();
    Ok(Some(guard))
}

/// A static cell pointer of a baked template address.
fn static_cell(ctx: &mut LowerCtx, address: u32, span: Span) -> Result<InstId, IrError> {
    ctx.builder.append(InstKind::StaticCell(address), span)
}

/// The `where` filter of one read: nothing for `null` or an empty record,
/// `eq` on `id` for a scalar, an `eq` (or an `and` of `eq`s) over the sorted
/// fields of a record.
fn read_filter(
    ctx: &mut LowerCtx,
    filter: InstId,
    filter_ty: TypeId,
    span: Span,
) -> Result<Option<InstId>, IrError> {
    match ctx.type_data(filter_ty)? {
        TypeData::Null => Ok(None),
        TypeData::Record(index) => {
            let names: Vec<String> = ctx
                .typed
                .types
                .record(index)
                .ok_or(IrError::Internal("lower: missing record shape"))?
                .fields
                .iter()
                .map(|(name, _)| name.clone())
                .collect();
            if names.is_empty() {
                return Ok(None);
            }
            let payload = ctx
                .builder
                .append(InstKind::CellLoadPayload(filter), span)?;
            let fields = ctx.builder.append(InstKind::I32WrapI64(payload), span)?;
            let mut filters = Vec::with_capacity(names.len());
            for (position, name) in names.iter().enumerate() {
                let index = i32::try_from(position)
                    .map_err(|_| IrError::Internal("lower: filter field index overflow"))?;
                let index_inst = ctx.builder.append(InstKind::ConstI32(index), span)?;
                let value = ctx.builder.append(
                    InstKind::CellSlot {
                        base: fields,
                        index: index_inst,
                    },
                    span,
                )?;
                filters.push(eq_filter(ctx, span, name, value)?);
            }
            if let [single] = filters.as_slice() {
                return Ok(Some(*single));
            }
            Ok(Some(and_filter(ctx, span, &filters)?))
        }
        // a scalar key selects by the default `id` field
        _ => Ok(Some(eq_filter(ctx, span, "id", filter)?)),
    }
}

/// The read QueryEntry: `{0: {0: from, 1: select, 2: where?}, 1: true, 3:
/// when?, 4: abort_on_skip?}`.
fn read_entry(
    ctx: &mut LowerCtx,
    table: InstId,
    filter: InstId,
    filter_ty: TypeId,
    when: Option<InstId>,
    transactional: bool,
    span: Span,
) -> Result<InstId, IrError> {
    let where_filter = read_filter(ctx, filter, filter_ty, span)?;
    if when.is_some() && where_filter.is_none() {
        return Err(IrError::Internal("lower: guarded read has no where filter"));
    }
    let select_cell = statics(ctx)?.select_cell;
    let mut read_pairs = vec![
        (static_i64_cell(ctx, span, 0)?, table),
        (
            static_i64_cell(ctx, span, 1)?,
            static_cell(ctx, select_cell, span)?,
        ),
    ];
    if let Some(where_cell) = where_filter {
        read_pairs.push((static_i64_cell(ctx, span, 2)?, where_cell));
    }
    let read_query = dynamic_map(ctx, span, &read_pairs)?;
    let batch_key = static_i64_cell(ctx, span, 0)?;
    let batch_op = dynamic_map(ctx, span, &[(batch_key, read_query)])?;
    entry_of(ctx, span, batch_op, when, transactional)
}

/// The insert QueryEntry: `{1: {0: insert_into, 2: records}, 1: true, ...}`.
fn insert_entry(
    ctx: &mut LowerCtx,
    table: InstId,
    document: InstId,
    when: Option<InstId>,
    transactional: bool,
    span: Span,
) -> Result<InstId, IrError> {
    let bytes = ctx
        .builder
        .append(InstKind::EncodeDocument { value: document }, span)?;
    let records = list_cells(ctx, span, &[bytes])?;
    let ins_key0 = static_i64_cell(ctx, span, 0)?;
    let ins_key2 = static_i64_cell(ctx, span, 2)?;
    let insert_op = dynamic_map(ctx, span, &[(ins_key0, table), (ins_key2, records)])?;
    let batch_key = static_i64_cell(ctx, span, 1)?;
    let batch_op = dynamic_map(ctx, span, &[(batch_key, insert_op)])?;
    entry_of(ctx, span, batch_op, when, transactional)
}

/// The update QueryEntry: `{2: {0: update, 1: where, 2: set}, 1: true}`.
fn update_entry(
    ctx: &mut LowerCtx,
    table: InstId,
    filter: InstId,
    set: InstId,
    span: Span,
) -> Result<InstId, IrError> {
    let normalized = ctx
        .builder
        .append(InstKind::NormalizeDocument { value: set }, span)?;
    let upd_key0 = static_i64_cell(ctx, span, 0)?;
    let upd_key1 = static_i64_cell(ctx, span, 1)?;
    let upd_key2 = static_i64_cell(ctx, span, 2)?;
    let update_op = dynamic_map(
        ctx,
        span,
        &[
            (upd_key0, table),
            (upd_key1, filter),
            (upd_key2, normalized),
        ],
    )?;
    let batch_key = static_i64_cell(ctx, span, 2)?;
    let batch_op = dynamic_map(ctx, span, &[(batch_key, update_op)])?;
    entry_of(ctx, span, batch_op, None, false)
}

/// The delete QueryEntry: `{4: {0: delete_from, 1: where}, 1: true}`.
fn delete_entry(
    ctx: &mut LowerCtx,
    table: InstId,
    filter: InstId,
    span: Span,
) -> Result<InstId, IrError> {
    let del_key0 = static_i64_cell(ctx, span, 0)?;
    let del_key1 = static_i64_cell(ctx, span, 1)?;
    let delete_op = dynamic_map(ctx, span, &[(del_key0, table), (del_key1, filter)])?;
    let batch_key = static_i64_cell(ctx, span, 4)?;
    let batch_op = dynamic_map(ctx, span, &[(batch_key, delete_op)])?;
    entry_of(ctx, span, batch_op, None, false)
}

/// The QueryEntry map around one `BatchOp` (`{0: op, 1: true, 3: when?, 4:
/// abort_on_skip?}`).
fn entry_of(
    ctx: &mut LowerCtx,
    span: Span,
    batch_op: InstId,
    when: Option<InstId>,
    transactional: bool,
) -> Result<InstId, IrError> {
    let true_cell = statics(ctx)?.true_cell;
    let mut pairs = vec![
        (static_i64_cell(ctx, span, 0)?, batch_op),
        (
            static_i64_cell(ctx, span, 1)?,
            static_cell(ctx, true_cell, span)?,
        ),
    ];
    if let Some(when_cell) = when {
        pairs.push((static_i64_cell(ctx, span, 3)?, when_cell));
        if transactional {
            pairs.push((
                static_i64_cell(ctx, span, 4)?,
                static_cell(ctx, true_cell, span)?,
            ));
        }
    }
    dynamic_map(ctx, span, &pairs)
}

/// Lowers one `query_ref_field(batch, alias, index, field)` call into a
/// runtime `FilterValue::QueryRef` cell; the checker guarantees the shape.
pub(crate) fn lower_query_ref_field_call(
    ctx: &mut LowerCtx,
    call_id: ExprId,
    span: Span,
) -> Result<InstId, IrError> {
    let arguments = match ctx.module.expression(call_id).map(|node| node.kind.clone()) {
        Some(ExprKind::Call { arguments, .. }) if arguments.len() == 4 => arguments,
        _ => return Err(IrError::Internal("lower: query reference call shape")),
    };
    let batch = lower_expr(ctx, arguments[0])?;
    let alias_cell = lower_expr(ctx, arguments[1])?;
    let index = lower_expr(ctx, arguments[2])?;
    let index = if matches!(ctx.type_data(ctx.expr_type(arguments[2])?)?, TypeData::I32) {
        ctx.builder.append(InstKind::SExtend64(index), span)?
    } else {
        index
    };
    let index_cell = i64_cell_of(ctx, span, index)?;
    let field_cell = lower_expr(ctx, arguments[3])?;
    query_ref_value(ctx, span, batch, alias_cell, index_cell, field_cell)
}
