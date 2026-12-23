//! Strict payload grammars for executable `FilterValue` tags 8–11 and the
//! `Filter` tree: exact key sets (duplicates/unknown rejected), unsigned-only
//! integers, required structural members, and recursion into every nested
//! `Filter`/`FilterValue`. Strings are content-opaque (the typed strict
//! decoder owns string validity). Bounds are the shared `MAX_RAW_WIRE_DEPTH`
//! plus [`MAX_FILTER_DEPTH`] for `Filter` nodes.
use crate::read::filter::MAX_FILTER_DEPTH;

use super::cursor::{
    enter_level, is_map_marker, read_frame, read_unsigned_id, Frame, RawCursor, RawCursorError,
};
use super::filter_value::walk_filter_value_fd;

/// Consume any MessagePack string (payload skipped, content opaque).
fn skip_str(cursor: &mut RawCursor<'_>) -> Result<(), RawCursorError> {
    if !matches!(cursor.peek_marker()?, 0xa0..=0xbf | 0xd9..=0xdb) {
        return Err(RawCursorError::Malformed);
    }
    read_frame(cursor)?;
    Ok(())
}

/// Consume a float32 element: float32/float64 markers only.
fn skip_f32(cursor: &mut RawCursor<'_>) -> Result<(), RawCursorError> {
    if !matches!(cursor.peek_marker()?, 0xca | 0xcb) {
        return Err(RawCursorError::Malformed);
    }
    read_frame(cursor)?;
    Ok(())
}

/// Walk a nonempty array of unsigned ids (the bare `IdPath` wire form).
fn walk_id_path(cursor: &mut RawCursor<'_>, level: usize) -> Result<(), RawCursorError> {
    let inner = enter_level(level)?;
    let count = match read_frame(cursor)? {
        Frame::Array(count) if count > 0 => count,
        _ => return Err(RawCursorError::Malformed),
    };
    for _ in 0..count {
        // FieldId is nonzero on the wire; a zero segment is refused.
        if read_unsigned_id(cursor)? == 0 {
            return Err(RawCursorError::Malformed);
        }
    }
    let _ = inner;
    Ok(())
}

/// Walk one `FieldTarget`: bare nonempty id-path array, `{0: output slot}`
/// or `{1: nil}` (record identity), exact one-entry maps only.
pub(super) fn walk_field_target(
    cursor: &mut RawCursor<'_>,
    level: usize,
) -> Result<(), RawCursorError> {
    if !is_map_marker(cursor.peek_marker()?) {
        return walk_id_path(cursor, level);
    }
    let inner = enter_level(level)?;
    match read_frame(cursor)? {
        Frame::Map(1) => {}
        _ => return Err(RawCursorError::Malformed),
    }
    match read_unsigned_id(cursor)? {
        0 => {
            read_unsigned_id(cursor)?;
        }
        1 => {
            if cursor.peek_marker()? != 0xc0 {
                return Err(RawCursorError::Malformed);
            }
            read_frame(cursor)?;
        }
        _ => return Err(RawCursorError::Malformed),
    }
    let _ = inner;
    Ok(())
}

/// Iterate the strictly-indexed fields of a numeric struct payload: a map
/// with at most `total` entries, every key an unsigned declaration index
/// `< total`, no duplicate and no unknown key. `required` is a bitmask of the
/// declaration indexes that MUST occur (bit `k` set = member `k` mandatory);
/// any missing required member is [`RawCursorError::Malformed`].
fn walk_struct_fields(
    cursor: &mut RawCursor<'_>,
    level: usize,
    total: u64,
    required: u64,
    mut visit: impl FnMut(&mut RawCursor<'_>, usize, u64) -> Result<(), RawCursorError>,
) -> Result<(), RawCursorError> {
    let inner = enter_level(level)?;
    let entries = match read_frame(cursor)? {
        Frame::Map(entries) if u64::try_from(entries).is_ok_and(|n| n <= total) => entries,
        _ => return Err(RawCursorError::Malformed),
    };
    let mut seen = 0u64;
    for _ in 0..entries {
        let key = read_unsigned_id(cursor)?;
        if key >= total || seen & (1 << key) != 0 {
            return Err(RawCursorError::Malformed);
        }
        seen |= 1 << key;
        visit(cursor, inner, key)?;
    }
    if seen & required != required {
        return Err(RawCursorError::Malformed);
    }
    Ok(())
}

/// Walk an array of `FilterValue` envelopes at `level`; `fdepth` is the
/// logical depth assigned to each element.
fn walk_filter_value_array(
    cursor: &mut RawCursor<'_>,
    level: usize,
    fdepth: usize,
) -> Result<(), RawCursorError> {
    let inner = enter_level(level)?;
    let count = match read_frame(cursor)? {
        Frame::Array(count) => count,
        _ => return Err(RawCursorError::Malformed),
    };
    for _ in 0..count {
        walk_filter_value_fd(cursor, inner, fdepth)?;
    }
    Ok(())
}

/// Walk one strict `NavStep`: bare unsigned 2/3/5 (All/Count/Identity) or
/// exact one-entry map `{0: nonzero field id}` (a reference field navigation
/// step names ONE nonzero field id, never an `IdPath` array), `{1: unsigned
/// index}` (signed `IndexFromEnd` rejected in both directions), `{4:
/// unsigned output slot}` or `{6: unsigned nested result slot}`.
fn walk_nav_step(cursor: &mut RawCursor<'_>, level: usize) -> Result<(), RawCursorError> {
    if !is_map_marker(cursor.peek_marker()?) {
        return match read_unsigned_id(cursor)? {
            2 | 3 | 5 => Ok(()),
            _ => Err(RawCursorError::Malformed),
        };
    }
    let inner = enter_level(level)?;
    match read_frame(cursor)? {
        Frame::Map(1) => {}
        _ => return Err(RawCursorError::Malformed),
    }
    match read_unsigned_id(cursor)? {
        0 => {
            // Single nonzero field id, not an IdPath array.
            if read_unsigned_id(cursor)? == 0 {
                return Err(RawCursorError::Malformed);
            }
        }
        1 | 4 | 6 => {
            read_unsigned_id(cursor)?;
        }
        _ => return Err(RawCursorError::Malformed),
    }
    let _ = inner;
    Ok(())
}

/// Walk one `RefStep`: exact two-field map `{0: unsigned op slot,
/// 1: [strict NavStep, ...]}`; both members are required (the steps array
/// may be empty).
pub(super) fn walk_ref_step(
    cursor: &mut RawCursor<'_>,
    level: usize,
) -> Result<(), RawCursorError> {
    walk_struct_fields(cursor, level, 2, 0b11, |cursor, inner, key| {
        match key {
            0 => {
                read_unsigned_id(cursor)?;
            }
            1 => {
                let arr = enter_level(inner)?;
                let count = match read_frame(cursor)? {
                    Frame::Array(count) => count,
                    _ => return Err(RawCursorError::Malformed),
                };
                for _ in 0..count {
                    walk_nav_step(cursor, arr)?;
                }
            }
            _ => return Err(RawCursorError::Malformed),
        }
        Ok(())
    })
}

/// Walk one `FnCall` payload: exactly the one-entry wrapper map
/// `{0: FnCall}` (tags 9–11 carry a `{0: ...}` payload wrapper), where the
/// inner `FnCall` is the exact one-entry discriminant map
/// `{0: name string}` for the simple form or `{1: {0: name, 1?:
/// [FilterValue, ...]}}` for the complex form (`args` is omitted on the wire
/// when empty; the complex `name` member is required).
pub(super) fn walk_fn_call(
    cursor: &mut RawCursor<'_>,
    level: usize,
    fdepth: usize,
) -> Result<(), RawCursorError> {
    // {0: ...} payload wrapper: exactly one entry keyed 0.
    let wrapped = enter_level(level)?;
    match read_frame(cursor)? {
        Frame::Map(1) => {}
        _ => return Err(RawCursorError::Malformed),
    }
    if read_unsigned_id(cursor)? != 0 {
        return Err(RawCursorError::Malformed);
    }
    // Numeric FnCall discriminant: {0: simple | 1: complex}.
    let discriminated = enter_level(wrapped)?;
    match read_frame(cursor)? {
        Frame::Map(1) => {}
        _ => return Err(RawCursorError::Malformed),
    }
    match read_unsigned_id(cursor)? {
        0 => skip_str(cursor),
        1 => walk_struct_fields(
            cursor,
            discriminated,
            2,
            1,
            |cursor, inner, key| match key {
                0 => skip_str(cursor),
                1 => walk_filter_value_array(cursor, inner, fdepth + 1),
                _ => Err(RawCursorError::Malformed),
            },
        ),
        _ => Err(RawCursorError::Malformed),
    }
}

/// Walk one `FilterExpr` payload: exactly the one-entry wrapper map
/// `{0: FilterExpr}`, where `FilterExpr` is the exact map
/// `{0: unit-op index 0..=19, 1: args}` with both members required.
pub(super) fn walk_filter_expr(
    cursor: &mut RawCursor<'_>,
    level: usize,
    fdepth: usize,
) -> Result<(), RawCursorError> {
    // {0: ...} payload wrapper: exactly one entry keyed 0.
    let wrapped = enter_level(level)?;
    match read_frame(cursor)? {
        Frame::Map(1) => {}
        _ => return Err(RawCursorError::Malformed),
    }
    if read_unsigned_id(cursor)? != 0 {
        return Err(RawCursorError::Malformed);
    }
    walk_struct_fields(cursor, wrapped, 2, 0b11, |cursor, inner, key| match key {
        0 => match read_unsigned_id(cursor)? {
            0..=19 => Ok(()),
            _ => Err(RawCursorError::Malformed),
        },
        1 => walk_filter_value_array(cursor, inner, fdepth + 1),
        _ => Err(RawCursorError::Malformed),
    })
}

/// Walk one `Cond` payload: exactly the one-entry wrapper map `{0: Cond}`,
/// where `Cond` is the exact map `{0: Filter, 1: then FilterValue,
/// 2: else FilterValue}` with all three members required; condition, then
/// and else sit one logical depth below the Cond value.
pub(super) fn walk_cond(
    cursor: &mut RawCursor<'_>,
    level: usize,
    fdepth: usize,
) -> Result<(), RawCursorError> {
    // {0: ...} payload wrapper: exactly one entry keyed 0.
    let wrapped = enter_level(level)?;
    match read_frame(cursor)? {
        Frame::Map(1) => {}
        _ => return Err(RawCursorError::Malformed),
    }
    if read_unsigned_id(cursor)? != 0 {
        return Err(RawCursorError::Malformed);
    }
    walk_struct_fields(cursor, wrapped, 3, 0b111, |cursor, inner, key| match key {
        0 => walk_filter(cursor, inner, fdepth + 1),
        1 | 2 => walk_filter_value_fd(cursor, inner, fdepth + 1),
        _ => Err(RawCursorError::Malformed),
    })
}

/// Walk one `Filter` tree node; `fdepth` is this Filter node's logical
/// depth (root under a Cond starts at the Cond value depth + 1): externally
/// tagged one-entry map keyed by the variant's declaration index
/// in `read/filter/filter_enum/filter_type.rs` (Eq=0 … Computed=26), value
/// the variant's struct payload keyed by field declaration index, with
/// omittable `skip_serializing_if` Option fields.
fn walk_filter(
    cursor: &mut RawCursor<'_>,
    level: usize,
    fdepth: usize,
) -> Result<(), RawCursorError> {
    if fdepth > MAX_FILTER_DEPTH {
        return Err(RawCursorError::DepthExceeded);
    }
    let inner = enter_level(level)?;
    match read_frame(cursor)? {
        Frame::Map(1) => {}
        _ => return Err(RawCursorError::Malformed),
    }
    let variant = read_unsigned_id(cursor)?;
    // Comparison / FieldEq: {0: Target, 1: FilterValue}.
    let cmp = |cursor: &mut RawCursor<'_>, inner: usize, key: u64| match key {
        0 => walk_field_target(cursor, inner),
        1 => walk_filter_value_fd(cursor, inner, fdepth + 1),
        _ => Err(RawCursorError::Malformed),
    };
    // Like/ILike/Regex: {0: Target, 1: pattern string}.
    let pattern = |cursor: &mut RawCursor<'_>, inner: usize, key: u64| match key {
        0 => walk_field_target(cursor, inner),
        1 => skip_str(cursor),
        _ => Err(RawCursorError::Malformed),
    };
    // In/NotIn/ContainsAny/ContainsAll: {0: Target, 1: [FilterValue]}.
    let set = |cursor: &mut RawCursor<'_>, inner: usize, key: u64| match key {
        0 => walk_field_target(cursor, inner),
        1 => walk_filter_value_array(cursor, inner, fdepth + 1),
        _ => Err(RawCursorError::Malformed),
    };
    // IsNull/IsNotNull/Exists/NotExists: {0: Target}.
    let presence = |cursor: &mut RawCursor<'_>, inner: usize, key: u64| match key {
        0 => walk_field_target(cursor, inner),
        _ => Err(RawCursorError::Malformed),
    };
    // Required structural members per `Filter` variant family (`walk_struct_fields`
    // bitmask: bit `k` = member `k` mandatory), matching the `skip_serializing_if`
    // Option fields in `read/filter/filter_enum/filter_type.rs`.
    match variant {
        0..=5 | 22 => walk_struct_fields(cursor, inner, 2, 0b11, cmp),
        6..=8 => walk_struct_fields(cursor, inner, 2, 0b11, pattern),
        9 | 10 | 17 | 18 => walk_struct_fields(cursor, inner, 1, 0b1, presence),
        11 | 12 | 14 | 15 => walk_struct_fields(cursor, inner, 2, 0b11, set),
        13 => walk_struct_fields(cursor, inner, 2, 0b11, cmp),
        // Between: {0: Target, 1: from, 2: to}.
        16 => walk_struct_fields(cursor, inner, 3, 0b111, |cursor, inner, key| match key {
            0 => walk_field_target(cursor, inner),
            1 | 2 => walk_filter_value_fd(cursor, inner, fdepth + 1),
            _ => Err(RawCursorError::Malformed),
        }),
        // And/Or: {0: [Filter, ...]}; Not: {0: Filter}.
        19 | 20 => walk_struct_fields(cursor, inner, 1, 0b1, |cursor, inner, key| {
            if key != 0 {
                return Err(RawCursorError::Malformed);
            }
            let arr = enter_level(inner)?;
            let count = match read_frame(cursor)? {
                Frame::Array(count) => count,
                _ => return Err(RawCursorError::Malformed),
            };
            for _ in 0..count {
                walk_filter(cursor, arr, fdepth + 1)?;
            }
            Ok(())
        }),
        21 => walk_struct_fields(cursor, inner, 1, 0b1, |cursor, inner, key| {
            if key != 0 {
                return Err(RawCursorError::Malformed);
            }
            walk_filter(cursor, inner, fdepth + 1)
        }),
        // ValueCompare: {0: left, 1: cmp op index 0..=5, 2: right}.
        23 => walk_struct_fields(cursor, inner, 3, 0b111, |cursor, inner, key| match key {
            0 | 2 => walk_filter_value_fd(cursor, inner, fdepth + 1),
            1 => match read_unsigned_id(cursor)? {
                0..=5 => Ok(()),
                _ => Err(RawCursorError::Malformed),
            },
            _ => Err(RawCursorError::Malformed),
        }),
        // Fts: {0: Target, 1: query str, 2?: mode str (serde default:
        // absent mode uses default_fts_mode), 3?: limit u32} — members 0
        // (field) and 1 (query) required; 2 and 3 optional.
        24 => walk_struct_fields(cursor, inner, 4, 0b011, |cursor, inner, key| match key {
            0 => walk_field_target(cursor, inner),
            1 | 2 => skip_str(cursor),
            3 => {
                read_unsigned_id(cursor)?;
                Ok(())
            }
            _ => Err(RawCursorError::Malformed),
        }),
        // VectorSimilarity: {0: Target, 1: [f32], 2: k u32, 3?: ef_search,
        // 4?: oversample f32} — the V1.1 Option fields may be omitted.
        25 => walk_struct_fields(cursor, inner, 5, 0b111, |cursor, inner, key| match key {
            0 => walk_field_target(cursor, inner),
            1 => {
                enter_level(inner)?;
                let count = match read_frame(cursor)? {
                    Frame::Array(count) => count,
                    _ => return Err(RawCursorError::Malformed),
                };
                for _ in 0..count {
                    skip_f32(cursor)?;
                }
                Ok(())
            }
            2 | 3 => {
                read_unsigned_id(cursor)?;
                Ok(())
            }
            4 => skip_f32(cursor),
            _ => Err(RawCursorError::Malformed),
        }),
        // Computed: {0: expr_op str, 1: Target, 2?: expr_args (omittable),
        // 3: cmp str, 4: value} — members 0,1,3,4 required, 2 optional.
        26 => walk_struct_fields(cursor, inner, 5, 0b1_1011, |cursor, inner, key| match key {
            0 | 3 => skip_str(cursor),
            1 => walk_field_target(cursor, inner),
            2 => walk_filter_value_array(cursor, inner, fdepth + 1),
            4 => walk_filter_value_fd(cursor, inner, fdepth + 1),
            _ => Err(RawCursorError::Malformed),
        }),
        _ => Err(RawCursorError::Malformed),
    }
}
