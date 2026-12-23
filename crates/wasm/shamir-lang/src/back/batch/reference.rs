//! Runtime reference guards for `batch_read` / `batch_insert` value slots.
//!
//! Each `ReferenceMarker` becomes `type_of(qref) == "kind"` plus, for i32
//! references, the signed-32-bit range checks; atoms combine into a single
//! `Filter::ValueCompare` or `Filter::And` filter cell.

use crate::api::Span;
use crate::back::batch::numeric::{
    and_filter, filter_int_value, filter_string_value, fn_call_value, i64_cell_of, query_ref_value,
    static_str_cell, value_compare_filter,
};
use crate::back::ir::{InstId, InstKind, IrError};
use crate::back::lower::LowerCtx;
use crate::sem::{ReferenceKind, ReferenceMarker};

/// Builds the guard filter cell of `markers` against `batch` in the current
/// block; `batch` must be a cell pointer yielded earlier in the same block.
pub(crate) fn guard_cell(
    ctx: &mut LowerCtx,
    batch: InstId,
    markers: &[ReferenceMarker],
    span: Span,
) -> Result<InstId, IrError> {
    if markers.is_empty() {
        return Err(IrError::Internal("lower: empty scalar reference guard"));
    }
    let mut atoms = Vec::new();
    for marker in markers {
        let (index, field) = parse_path(&marker.path)?;
        let kind = match marker.kind {
            ReferenceKind::String => "string",
            ReferenceKind::Bool => "bool",
            ReferenceKind::Bytes => "bytes",
            ReferenceKind::F64 => "f64",
            ReferenceKind::I32 | ReferenceKind::I64 => "int",
        };
        // the sem layer normalizes aliases with a leading '@'; the batch
        // alias registry stores the bare language alias
        let alias_cell = static_str_cell(ctx, span, marker.alias.trim_start_matches('@'))?;
        let index_value = ctx.builder.append(InstKind::ConstI64(index), span)?;
        let index_cell = i64_cell_of(ctx, span, index_value)?;
        let field_cell = static_str_cell(ctx, span, field)?;
        let qref = query_ref_value(ctx, span, batch, alias_cell, index_cell, field_cell)?;
        let type_of = fn_call_value(ctx, span, "value_nav/type_of", &[qref])?;
        let expected = filter_string_value(ctx, span, kind)?;
        atoms.push(value_compare_filter(ctx, span, type_of, 0, expected)?);
        if matches!(marker.kind, ReferenceKind::I32) {
            let lower = filter_int_value(ctx, span, i32::MIN as i64)?;
            atoms.push(value_compare_filter(ctx, span, qref, 3, lower)?);
            let upper = filter_int_value(ctx, span, i32::MAX as i64)?;
            atoms.push(value_compare_filter(ctx, span, qref, 5, upper)?);
        }
    }
    match atoms.as_slice() {
        [single] => Ok(*single),
        _ => and_filter(ctx, span, &atoms),
    }
}

/// Parses `"[{index}].{field}"`; malformed paths are an internal invariant.
fn parse_path(path: &str) -> Result<(i64, &str), IrError> {
    let rest = path
        .strip_prefix('[')
        .and_then(|rest| rest.split_once("]."))
        .ok_or(IrError::Internal("lower: malformed reference path"))?;
    let index = rest
        .0
        .parse::<i64>()
        .map_err(|_| IrError::Internal("lower: malformed reference index"))?;
    Ok((index, rest.1))
}
