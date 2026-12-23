//! Raw `FilterValue` grammar tests: literal tag marker validation (tags
//! 1–5) and logical depth accounting matching `check_filter_value_depth`
//! (Cond then/else, Array, FnCall, Expr children), with boundaries at
//! `MAX_FILTER_DEPTH`.

use crate::read::filter::MAX_FILTER_DEPTH;
use crate::wire::preflight::raw_cursor::{walk_filter_value, RawCursor, RawCursorError};

/// Wrap `inner` as the single element of a tag-6 `FilterValue` array:
/// `{6: [inner]}`.
fn array_wrap(inner: &[u8]) -> Vec<u8> {
    let mut body = vec![0x81, 0x06, 0x91];
    body.extend_from_slice(inner);
    body
}

/// Wrap `inner` as Cond member `slot` (1 = then, 2 = else) of a tag-11
/// `Cond` whose condition is the minimal IsNull filter on field id 17.
fn cond_wrap(inner: &[u8], slot: u8) -> Vec<u8> {
    let mut body = vec![0x81, 0x0b, 0x81, 0x00, 0x83, 0x00];
    body.extend_from_slice(&[0x81, 0x09, 0x81, 0x00, 0x91, 0x11]);
    if slot == 1 {
        body.extend_from_slice(&[0x01]);
        body.extend_from_slice(inner);
        body.extend_from_slice(&[0x02, 0x00]);
    } else {
        body.extend_from_slice(&[0x01, 0x00, 0x02]);
        body.extend_from_slice(inner);
    }
    body
}

/// Wrap `inner` inside the complex args of a tag-9 `FnCall`:
/// `{9: {0: {1: {0: "f", 1: [inner]}}}}`.
fn fn_call_wrap(inner: &[u8]) -> Vec<u8> {
    let mut body = vec![
        0x81, 0x09, 0x81, 0x00, 0x81, 0x01, 0x82, 0x00, 0xa1, b'f', 0x01, 0x91,
    ];
    body.extend_from_slice(inner);
    body
}

/// Wrap `inner` as the sole argument of a tag-10 `FilterExpr`:
/// `{10: {0: {0: op 0, 1: [inner]}}}`.
fn expr_wrap(inner: &[u8]) -> Vec<u8> {
    let mut body = vec![0x81, 0x0a, 0x81, 0x00, 0x82, 0x00, 0x00, 0x01, 0x91];
    body.extend_from_slice(inner);
    body
}

/// Wrap `inner` in a `Not` filter: `{21: {0: inner}}`.
fn not_filter_wrap(inner: &[u8]) -> Vec<u8> {
    let mut body = vec![0x81, 0x15, 0x81, 0x00];
    body.extend_from_slice(inner);
    body
}

/// Build `layers` nested array wrappers around `body`.
fn array_chain_around(mut body: Vec<u8>, layers: usize) -> Vec<u8> {
    for _ in 0..layers {
        body = array_wrap(&body);
    }
    body
}

/// Apply `wrap` `layers` times around the bare tag-0 Null scalar.
fn nested_null(layers: usize, wrap: impl Fn(&[u8]) -> Vec<u8>) -> Vec<u8> {
    let mut body = vec![0x00];
    for _ in 0..layers {
        body = wrap(&body);
    }
    body
}

/// Cond whose condition is `layers` nested `Not` filters around IsNull on
/// field id 17 (then/else are bare Null).
fn cond_with_not_condition(layers: usize) -> Vec<u8> {
    let mut filter = vec![0x81, 0x09, 0x81, 0x00, 0x91, 0x11];
    for _ in 0..layers {
        filter = not_filter_wrap(&filter);
    }
    let mut body = vec![0x81, 0x0b, 0x81, 0x00, 0x83, 0x00];
    body.extend_from_slice(&filter);
    body.extend_from_slice(&[0x01, 0x00, 0x02, 0x00]);
    body
}

/// Walk one whole `FilterValue` body; on success assert full consumption.
fn walk(body: &[u8]) -> Result<(), RawCursorError> {
    let mut cursor = RawCursor::new(body);
    walk_filter_value(&mut cursor, 0)?;
    assert_eq!(cursor.position(), body.len());
    Ok(())
}

/// Assert `MAX_FILTER_DEPTH - 1` wrappers around the bare Null leaf are
/// accepted (leaf depth = MAX_FILTER_DEPTH) and one more is refused.
fn assert_depth_boundary(wrap: impl Fn(&[u8]) -> Vec<u8> + Copy) {
    let at_limit = nested_null(MAX_FILTER_DEPTH - 1, wrap);
    assert_eq!(walk(&at_limit), Ok(()), "depth {MAX_FILTER_DEPTH} accepted");
    let over_limit = nested_null(MAX_FILTER_DEPTH, wrap);
    assert_eq!(
        walk(&over_limit),
        Err(RawCursorError::DepthExceeded),
        "depth {} refused",
        MAX_FILTER_DEPTH + 1
    );
}

#[test]
fn literal_tags_validate_scalar_marker_classes() {
    assert_eq!(walk(&[0x00]), Ok(()));
    assert_eq!(walk(&[0x81, 0x01, 0xc3]), Ok(()));
    assert_eq!(walk(&[0x81, 0x01, 0xc2]), Ok(()));
    assert_eq!(walk(&[0x81, 0x01, 0xc0]), Err(RawCursorError::Malformed));
    assert_eq!(walk(&[0x81, 0x01, 0x01]), Err(RawCursorError::Malformed));

    assert_eq!(walk(&[0x81, 0x02, 0x07]), Ok(()));
    assert_eq!(walk(&[0x81, 0x02, 0xff]), Ok(()));
    assert_eq!(walk(&[0x81, 0x02, 0xcf, 0, 0, 0, 0, 0, 0, 0, 1]), Ok(()));
    assert_eq!(
        walk(&[0x81, 0x02, 0xca, 0x3f, 0x80, 0, 0]),
        Err(RawCursorError::Malformed)
    );
    assert_eq!(walk(&[0x81, 0x02, 0xc0]), Err(RawCursorError::Malformed));
    assert_eq!(
        walk(&[0x81, 0x02, 0xa1, b'1']),
        Err(RawCursorError::Malformed)
    );

    assert_eq!(
        walk(&[0x81, 0x03, 0xcb, 0x3f, 0xf8, 0, 0, 0, 0, 0, 0]),
        Ok(())
    );
    assert_eq!(walk(&[0x81, 0x03, 0xca, 0x3f, 0xc0, 0, 0]), Ok(()));
    assert_eq!(walk(&[0x81, 0x03, 0x01]), Err(RawCursorError::Malformed));
    assert_eq!(walk(&[0x81, 0x03, 0xc0]), Err(RawCursorError::Malformed));

    assert_eq!(walk(&[0x81, 0x04, 0xc4, 0x02, 0x01, 0x02]), Ok(()));
    assert_eq!(walk(&[0x81, 0x04, 0xc5, 0x00, 0x01, 0x42]), Ok(()));
    assert_eq!(
        walk(&[0x81, 0x04, 0xd9, 0x02, 0x01, 0xff]),
        Err(RawCursorError::Malformed)
    );
    assert_eq!(
        walk(&[0x81, 0x04, 0xa1, b'x']),
        Err(RawCursorError::Malformed)
    );
    assert_eq!(walk(&[0x81, 0x04, 0x90]), Err(RawCursorError::Malformed));

    assert_eq!(walk(&[0x81, 0x05, 0xa1, b'x']), Ok(()));
    assert_eq!(walk(&[0x81, 0x05, 0xd9, 0x01, b'x']), Ok(()));
    assert_eq!(
        walk(&[0x81, 0x05, 0xc4, 0x01, b'x']),
        Err(RawCursorError::Malformed)
    );
    assert_eq!(walk(&[0x81, 0x05, 0x01]), Err(RawCursorError::Malformed));
    assert_eq!(walk(&[0x81, 0x05, 0xc0]), Err(RawCursorError::Malformed));
}

#[test]
fn filter_value_depth_boundaries_match_logical_limit() {
    assert_depth_boundary(array_wrap);
    assert_depth_boundary(expr_wrap);
    assert_depth_boundary(|inner| cond_wrap(inner, 1));
    assert_depth_boundary(|inner| cond_wrap(inner, 2));
    // FnCall layers cost five physical levels each, so the physical bound
    // refuses a 64-wrapper chain; it must still be DepthExceeded.
    let deep_fn = nested_null(MAX_FILTER_DEPTH, fn_call_wrap);
    assert_eq!(walk(&deep_fn), Err(RawCursorError::DepthExceeded));
}

#[test]
fn filter_value_branch_children_charge_logical_depth() {
    // Cond then/else values sit one logical level below the Cond: an array
    // chain of MAX_FILTER_DEPTH - 2 layers fits, one more overflows.
    for slot in [1u8, 2] {
        let at_limit = cond_wrap(&nested_null(MAX_FILTER_DEPTH - 2, array_wrap), slot);
        assert_eq!(walk(&at_limit), Ok(()), "Cond slot {slot} at limit");
        let over = cond_wrap(&nested_null(MAX_FILTER_DEPTH - 1, array_wrap), slot);
        assert_eq!(
            walk(&over),
            Err(RawCursorError::DepthExceeded),
            "Cond slot {slot} over limit"
        );
    }
    // Cond condition Filter sits one level below the Cond: MAX_FILTER_DEPTH
    // - 2 Not wrappers around IsNull fit, one more refuses.
    let cond_filter_limit = cond_with_not_condition(MAX_FILTER_DEPTH - 2);
    assert_eq!(walk(&cond_filter_limit), Ok(()));
    let cond_filter_over = cond_with_not_condition(MAX_FILTER_DEPTH - 1);
    assert_eq!(walk(&cond_filter_over), Err(RawCursorError::DepthExceeded));
    // FnCall args sit one level below the FnCall: MAX_FILTER_DEPTH - 2
    // array wrappers around a FnCall leaf fit; one more overflows only if
    // the FnCall args child charges its logical level (physical depth stays
    // below MAX_RAW_WIRE_DEPTH).
    let fn_limit = array_chain_around(fn_call_wrap(&[0x00]), MAX_FILTER_DEPTH - 2);
    assert_eq!(walk(&fn_limit), Ok(()));
    let fn_over = array_chain_around(fn_call_wrap(&[0x00]), MAX_FILTER_DEPTH - 1);
    assert_eq!(walk(&fn_over), Err(RawCursorError::DepthExceeded));
}
