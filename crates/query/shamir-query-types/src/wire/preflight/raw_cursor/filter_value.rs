//! Numeric `FilterValue` envelope walking: one-entry unsigned-keyed tag
//! maps with per-tag payload dispatch (element-wise tag 6, executable tags
//! 8–12 via their strict grammar modules, reactive tag 16, field-reference
//! tag 7 via the strict `FieldTarget` grammar, structurally skipped tags
//! 13–15).
use super::cursor::{
    enter_level, is_map_marker, read_frame, read_unsigned_id, skip_value_at_depth, Frame,
    RawCursor, RawCursorError,
};
use super::grammar::{walk_cond, walk_field_target, walk_filter_expr, walk_fn_call, walk_ref_step};

/// Numeric [`FilterValue`] wire tags (`read/filter/filter_value.rs`, numeric
/// serde): tag 0 is the bare unsigned `0` scalar; tags 1..=16 are one-entry
/// unsigned-keyed maps.
const MAX_FILTER_VALUE_TAG: u64 = 16;

/// Walk one numeric `FilterValue` envelope at the cursor with a fresh
/// logical filter-depth budget (numeric caps walk entry). Narrower than
/// [`RawCursor`]'s own visibility: only the numeric preflight walker and
/// its tests may enter here.
pub(in crate::wire::preflight) fn walk_filter_value(
    cursor: &mut RawCursor<'_>,
    parent_depth: usize,
) -> Result<(), RawCursorError> {
    walk_filter_value_fd(cursor, parent_depth, 0)
}

/// Walk one numeric `FilterValue` envelope at the cursor (shared depth
/// ledger semantics like [`skip_value_at_depth`]: `parent_depth` is the
/// level of the owner; the envelope map itself occupies level
/// `parent_depth + 1`). `fdepth` is the number of enclosing `Filter` nodes
/// already descended, capped by `MAX_FILTER_DEPTH`. The envelope must be
/// the bare unsigned `0` (tag 0, `Null`) or a ONE-entry map keyed by a
/// known FilterValue tag (`0 < tag <=` [`MAX_FILTER_VALUE_TAG`]): tag 6
/// recurses element-wise, tags 8–11 enforce their exact payload grammars
/// (tags 9–11 behind a `{0: ...}` payload wrapper), tags 12/16 their exact
/// payload maps (tag 16 index `0..=3`), and tags 13–15 are structurally
/// skipped — the typed strict decoder owns their payload grammar.
pub(super) fn walk_filter_value_fd(
    cursor: &mut RawCursor<'_>,
    parent_depth: usize,
    fdepth: usize,
) -> Result<(), RawCursorError> {
    let marker = cursor.peek_marker()?;
    if marker == 0x00 {
        cursor.take(1)?;
        return Ok(());
    }
    if !is_map_marker(marker) {
        return Err(RawCursorError::Malformed);
    }
    let level = enter_level(parent_depth)?;
    let entries = match read_frame(cursor)? {
        Frame::Map(entries) => entries,
        _ => return Err(RawCursorError::Malformed),
    };
    if entries != 1 {
        return Err(RawCursorError::Malformed);
    }
    let tag = read_unsigned_id(cursor)?;
    if tag == 0 || tag > MAX_FILTER_VALUE_TAG {
        return Err(RawCursorError::Malformed);
    }
    walk_filter_value_payload(cursor, level, tag, fdepth)
}

/// Walk the payload of one known FilterValue tag; `level` is the level the
/// envelope map occupies (payload containers start at `level + 1`) and
/// `fdepth` is the inherited logical `Filter` nesting count.
pub(super) fn walk_filter_value_payload(
    cursor: &mut RawCursor<'_>,
    level: usize,
    tag: u64,
    fdepth: usize,
) -> Result<(), RawCursorError> {
    if tag == 6 {
        // Array: the only FilterValue shape whose payload is a sequence of
        // FilterValues; recurse element-wise.
        let array_level = enter_level(level)?;
        let elements = match read_frame(cursor)? {
            Frame::Array(elements) => elements,
            _ => return Err(RawCursorError::Malformed),
        };
        for _ in 0..elements {
            walk_filter_value_fd(cursor, array_level, fdepth)?;
        }
        return Ok(());
    }
    if tag == 7 {
        // FieldRef: payload is exactly the one-entry {0: Target} map whose
        // value is one wire `FieldTarget` — a bare nonempty IdPath array,
        // `{0: output slot}` or `{1: nil}` (field-id-wire.md rows 4/2/3);
        // the strict FieldTarget walk refuses zero field-id segments. Any
        // other key or payload shape is refused. The raw layer accepts the
        // target STRUCTURALLY only; semantic legality stays upstream in the
        // typed decoder.
        let inner = enter_level(level)?;
        match read_frame(cursor)? {
            Frame::Map(1) => {}
            _ => return Err(RawCursorError::Malformed),
        }
        if read_unsigned_id(cursor)? != 0 {
            return Err(RawCursorError::Malformed);
        }
        return walk_field_target(cursor, inner);
    }
    if tag == 8 {
        // QueryRef: payload is exactly one RefStep map {0: op slot,
        // 1: step sequence} with strict unsigned navigation steps.
        return walk_ref_step(cursor, level);
    }
    if tag == 9 {
        // FnCall: {0: ...} wrapper + numeric discriminant.
        return walk_fn_call(cursor, level, fdepth);
    }
    if tag == 10 {
        // Expr: payload is the {0: ...} wrapper around one FilterExpr
        // {0: op index, 1: args}.
        return walk_filter_expr(cursor, level, fdepth);
    }
    if tag == 11 {
        // Cond: payload is the {0: ...} wrapper around one Cond
        // {0: Filter, 1: then, 2: else}.
        return walk_cond(cursor, level, fdepth);
    }
    if tag == 12 {
        // Param: payload is exactly the one-entry map {0: unsigned slot};
        // the payload map charges one physical depth level.
        enter_level(level)?;
        match read_frame(cursor)? {
            Frame::Map(1) => {}
            _ => return Err(RawCursorError::Malformed),
        }
        if read_unsigned_id(cursor)? != 0 {
            return Err(RawCursorError::Malformed);
        }
        read_unsigned_id(cursor)?;
        return Ok(());
    }
    if tag == 16 {
        // Reactive: payload is exactly the one-entry map {0: unsigned event
        // field}, the built-in member selector index in 0..=3; the payload
        // map charges one physical depth level.
        enter_level(level)?;
        match read_frame(cursor)? {
            Frame::Map(1) => {}
            _ => return Err(RawCursorError::Malformed),
        }
        if read_unsigned_id(cursor)? != 0 {
            return Err(RawCursorError::Malformed);
        }
        if read_unsigned_id(cursor)? > 3 {
            return Err(RawCursorError::Malformed);
        }
        return Ok(());
    }
    // Tags 13–15 carry no Filter/FilterValue recursion and are structurally
    // skipped at the envelope's level.
    skip_value_at_depth(cursor, level)
}
