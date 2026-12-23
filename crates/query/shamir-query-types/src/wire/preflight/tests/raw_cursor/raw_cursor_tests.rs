//! Tests for the raw cursor and depth walker (`raw_cursor.rs`).
//!
//! All tests use all-failure aggregation: every case runs, failures are
//! collected, and the single assertion reports them together instead of
//! stopping at the first failing sample.

use crate::wire::preflight::raw_cursor::{
    read_frame, read_unsigned_id, skip_value_at_depth, walk_raw_body, walk_storage_value, Frame,
    RawCursor, RawCursorError, MAX_RAW_WIRE_DEPTH,
};

/// Positive fixint `0` (a scalar occupying one byte).
const ZERO: u8 = 0x00;
/// One-element fixarray marker.
const ARRAY1: u8 = 0x91;
/// Two-element fixarray marker.
const ARRAY2: u8 = 0x92;
/// One-entry fixmap marker (value decided by the next byte).
const MAP1: u8 = 0x81;
/// nil marker.
const NIL: u8 = 0xc0;
/// str8 / str16 / bin8 / bin16 markers.
const STR8: u8 = 0xd9;
const STR16: u8 = 0xda;
const BIN8: u8 = 0xc4;
const BIN16: u8 = 0xc5;
/// ext 8/16/32 and fixext 1/2/4/8 markers.
const EXT8: u8 = 0xc7;
const EXT16: u8 = 0xc8;
const EXT32: u8 = 0xc9;
const FIXEXT1: u8 = 0xd4;
const FIXEXT2: u8 = 0xd5;
const FIXEXT4: u8 = 0xd6;
const FIXEXT8: u8 = 0xd7;
const FIXEXT16: u8 = 0xd8;

/// Collect failures across all samples and assert none at the end.
struct Failures {
    cases: Vec<&'static str>,
    failures: Vec<String>,
}

impl Failures {
    fn new(cases: &[&'static str]) -> Self {
        Self {
            cases: cases.to_vec(),
            failures: Vec::new(),
        }
    }

    fn expect_ok(&mut self, name: &'static str, result: Result<(), RawCursorError>) {
        if let Err(err) = result {
            self.failures
                .push(format!("{name}: expected Ok, got {err:?}"));
        }
    }

    fn expect_err(
        &mut self,
        name: &'static str,
        result: Result<(), RawCursorError>,
        want: RawCursorError,
    ) {
        match result {
            Ok(()) => self
                .failures
                .push(format!("{name}: expected {want:?}, got Ok")),
            Err(got) => {
                if got != want {
                    self.failures
                        .push(format!("{name}: expected {want:?}, got {got:?}"));
                }
            }
        }
    }

    fn finish(self) {
        assert!(
            self.failures.is_empty(),
            "{} of {} cases failed:\n{}",
            self.failures.len(),
            self.cases.len(),
            self.failures.join("\n")
        );
    }
}

/// `n` nested one-element arrays with a nil at the bottom.
fn nested_arrays(n: usize) -> Vec<u8> {
    let mut body = vec![ARRAY1; n];
    body.push(NIL);
    body
}

/// `n` nested one-entry maps whose keys are fixint 0, with a nil at the
/// bottom (`81 00` repeated `n` times, then `c0`).
fn nested_maps(n: usize) -> Vec<u8> {
    let mut body = Vec::with_capacity(2 * n + 1);
    for _ in 0..n {
        body.push(MAP1);
        body.push(ZERO);
    }
    body.push(NIL);
    body
}

#[test]
fn depth_bound_arrays_and_maps() {
    let mut f = Failures::new(&[
        "256 nested arrays accepted",
        "257 nested arrays refused",
        "256 nested maps accepted",
        "257 nested maps refused",
    ]);
    f.expect_ok(
        "256 nested arrays accepted",
        walk_raw_body(&nested_arrays(256)),
    );
    f.expect_err(
        "257 nested arrays refused",
        walk_raw_body(&nested_arrays(257)),
        RawCursorError::DepthExceeded,
    );
    f.expect_ok("256 nested maps accepted", walk_raw_body(&nested_maps(256)));
    f.expect_err(
        "257 nested maps refused",
        walk_raw_body(&nested_maps(257)),
        RawCursorError::DepthExceeded,
    );
    f.finish();
}

#[test]
fn depth_on_map_key_and_value_paths() {
    // Depth is counted on the key path: `81` opens a map whose KEY is a
    // container chain 255 deep, the map's value being a plain nil.
    let mut key_nested = vec![MAP1]; // outer map: key = nested container
    key_nested.extend(nested_arrays(255));
    key_nested.push(ZERO); // map value after the key chain
                           // Depth is counted on the value path: map key 0, then a 256-deep value.
    let mut value_nested = vec![MAP1, ZERO];
    value_nested.extend(nested_arrays(255));

    let mut f = Failures::new(&[
        "256-deep key path accepted",
        "257-deep key path refused",
        "256-deep value path accepted",
        "257-deep value path refused",
    ]);
    f.expect_ok("256-deep key path accepted", walk_raw_body(&key_nested));
    // One more array level pushes the key chain to 256 within the outer map,
    // i.e. the 257th container overall.
    let mut too_deep_key = vec![MAP1];
    too_deep_key.extend(nested_arrays(256));
    too_deep_key.push(ZERO);
    f.expect_err(
        "257-deep key path refused",
        walk_raw_body(&too_deep_key),
        RawCursorError::DepthExceeded,
    );
    f.expect_ok("256-deep value path accepted", walk_raw_body(&value_nested));
    let mut too_deep_value = vec![MAP1, ZERO];
    too_deep_value.extend(nested_arrays(256));
    f.expect_err(
        "257-deep value path refused",
        walk_raw_body(&too_deep_value),
        RawCursorError::DepthExceeded,
    );
    f.finish();
}

#[test]
fn scalars_do_not_add_depth() {
    // A 256-container chain where each of the first 255 arrays is a
    // two-element fixarray holding [scalar nil, nested child]: the scalar
    // siblings must not add depth, and there are no trailing bytes.
    let mut body = Vec::with_capacity(512);
    for _ in 0..255 {
        body.push(ARRAY2);
        body.push(NIL); // scalar sibling next to the nested child
    }
    body.push(ARRAY1);
    body.push(NIL); // leaf nil inside the 256th container
    let mut f = Failures::new(&[
        "scalars accepted at max depth",
        "bound constant",
        "same shape one level deeper refused",
    ]);
    f.expect_ok("scalars accepted at max depth", walk_raw_body(&body));
    // The identical shape nested one level deeper must hit the depth bound,
    // proving the acceptance above is exactly at the 256-container limit.
    let mut deeper = Vec::with_capacity(body.len() + 3);
    deeper.push(ARRAY2);
    deeper.push(NIL); // scalar sibling at the new root level
    deeper.extend_from_slice(&body); // nested child: the original 256-chain
    f.expect_err(
        "same shape one level deeper refused",
        walk_raw_body(&deeper),
        RawCursorError::DepthExceeded,
    );
    if MAX_RAW_WIRE_DEPTH != 256 {
        f.failures.push(format!(
            "MAX_RAW_WIRE_DEPTH is {MAX_RAW_WIRE_DEPTH}, want 256"
        ));
    }
    f.finish();
}

#[test]
fn str_and_bin_payloads_under_max_depth() {
    let mut f = Failures::new(&[
        "str8 under max depth",
        "str16 under max depth",
        "bin8 under max depth",
        "bin16 under max depth",
    ]);
    // str8 with a short payload inside a deep (but legal) chain.
    let mut str8 = vec![ARRAY1; 255];
    str8.extend_from_slice(&[STR8, 3, b'a', b'b', b'c']);
    f.expect_ok("str8 under max depth", walk_raw_body(&str8));

    let mut str16 = vec![ARRAY1; 255];
    str16.extend_from_slice(&[STR16, 0, 2, b'x', b'y']);
    f.expect_ok("str16 under max depth", walk_raw_body(&str16));

    let mut bin8 = vec![ARRAY1; 255];
    bin8.extend_from_slice(&[BIN8, 2, 0xde, 0xad]);
    f.expect_ok("bin8 under max depth", walk_raw_body(&bin8));

    let mut bin16 = vec![ARRAY1; 255];
    bin16.extend_from_slice(&[BIN16, 0, 1, 0x42]);
    f.expect_ok("bin16 under max depth", walk_raw_body(&bin16));
    f.finish();
}

#[test]
fn truncated_declared_lengths() {
    // Declared payload lengths running past the frame must yield Truncated
    // before any slicing (no panic, no slice, no allocation).
    let mut f = Failures::new(&[
        "truncated str8",
        "truncated str16",
        "truncated bin8",
        "truncated bin16",
    ]);
    f.expect_err(
        "truncated str8",
        walk_raw_body(&[STR8, 10, b'a']),
        RawCursorError::Truncated,
    );
    f.expect_err(
        "truncated str16",
        walk_raw_body(&[STR16, 0, 200, b'a', b'b']),
        RawCursorError::Truncated,
    );
    f.expect_err(
        "truncated bin8",
        walk_raw_body(&[BIN8, 5, 0x01, 0x02]),
        RawCursorError::Truncated,
    );
    f.expect_err(
        "truncated bin16",
        walk_raw_body(&[BIN16, 1, 0, 0x01]),
        RawCursorError::Truncated,
    );
    f.finish();
}

#[test]
fn truncated_declared_lengths_do_not_panic() {
    // Same truncation cases exercised through skip_value/read_frame to ensure
    // the typed error surfaces before any slicing on every entry path.
    let mut f = Failures::new(&[
        "skip_value truncated str8",
        "skip_value truncated bin16",
        "read_frame truncated str16",
    ]);
    let mut cur = RawCursor::new(&[STR8, 255]);
    f.expect_err(
        "skip_value truncated str8",
        skip_value_at_depth(&mut cur, 0),
        RawCursorError::Truncated,
    );
    let mut cur = RawCursor::new(&[BIN16, 0xff, 0xff, 0x00]);
    f.expect_err(
        "skip_value truncated bin16",
        skip_value_at_depth(&mut cur, 0),
        RawCursorError::Truncated,
    );
    let mut cur = RawCursor::new(&[STR16, 0x01]);
    f.expect_err(
        "read_frame truncated str16",
        read_frame(&mut cur).map(|_| ()),
        RawCursorError::Truncated,
    );
    f.finish();
}

#[test]
fn malformed_marker_and_trailing_bytes() {
    let mut f = Failures::new(&[
        "0xc1 malformed",
        "0xc1 nested",
        "trailing scalar",
        "trailing after map",
    ]);
    f.expect_err(
        "0xc1 malformed",
        walk_raw_body(&[0xc1]),
        RawCursorError::Malformed,
    );
    f.expect_err(
        "0xc1 nested",
        walk_raw_body(&[ARRAY1, 0xc1]),
        RawCursorError::Malformed,
    );
    f.expect_err(
        "trailing scalar",
        walk_raw_body(&[ZERO, ZERO]),
        RawCursorError::Malformed,
    );
    f.expect_err(
        "trailing after map",
        walk_raw_body(&[MAP1, ZERO, ZERO, ZERO]),
        RawCursorError::Malformed,
    );
    f.finish();
}

#[test]
fn ext_values_are_skipped_with_type_byte() {
    // Ext format: ext8/16/32 = marker, declared length N (DATA bytes only),
    // then the ext-type byte, then N data bytes; fixext1/2/4/8 = marker,
    // ext-type byte, then exactly 1/2/4/8 data bytes. The walker must skip
    // the type byte and payload without interpreting either.
    let mut f = Failures::new(&[
        "ext8 accepted",
        "ext16 accepted",
        "ext32 accepted",
        "fixext1 accepted",
        "fixext2 accepted",
        "fixext4 accepted",
        "fixext8 accepted",
        "fixext16 accepted",
        "ext under max depth",
        "ext payload bytes consumed exactly",
        "truncated ext8",
        "truncated ext16",
        "truncated ext32",
        "truncated fixext4",
        "truncated fixext16",
    ]);
    // ext8: c7 05 0x2a <5 data bytes>; the 0x2a type byte is arbitrary.
    f.expect_ok(
        "ext8 accepted",
        walk_raw_body(&[EXT8, 5, 0x2a, 1, 2, 3, 4, 5]),
    );
    // ext16: c8 00 05 0x7f <5 data bytes>.
    f.expect_ok(
        "ext16 accepted",
        walk_raw_body(&[EXT16, 0, 5, 0x7f, 9, 8, 7, 6, 5]),
    );
    // ext32: c9 00 00 00 03 0x01 <3 data bytes>.
    f.expect_ok(
        "ext32 accepted",
        walk_raw_body(&[EXT32, 0, 0, 0, 3, 0x01, 0xaa, 0xbb, 0xcc]),
    );
    // fixext1/2/4/8: marker, type byte, exact-size payload.
    f.expect_ok("fixext1 accepted", walk_raw_body(&[FIXEXT1, 0x42, 0xde]));
    f.expect_ok(
        "fixext2 accepted",
        walk_raw_body(&[FIXEXT2, 0x42, 0xad, 0xbe]),
    );
    f.expect_ok(
        "fixext4 accepted",
        walk_raw_body(&[FIXEXT4, 0x42, 1, 2, 3, 4]),
    );
    f.expect_ok(
        "fixext8 accepted",
        walk_raw_body(&[FIXEXT8, 0x42, 1, 2, 3, 4, 5, 6, 7, 8]),
    );
    // fixext16: d8, type byte, exactly 16 payload bytes.
    f.expect_ok(
        "fixext16 accepted",
        walk_raw_body(&[
            FIXEXT16, 0x42, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16,
        ]),
    );
    // An ext value nested inside a near-max depth chain is still just a
    // scalar: it must not add depth.
    let mut deep_ext = vec![ARRAY1; 255];
    deep_ext.extend_from_slice(&[EXT8, 2, 0x00, 0xca, 0xfe]);
    f.expect_ok("ext under max depth", walk_raw_body(&deep_ext));

    // Exact byte accounting via skip_value: ext8 with N=3 consumes exactly
    // 1 marker + 1 length + 1 type + 3 data = 6 bytes.
    let mut cur = RawCursor::new(&[EXT8, 3, 0x2a, 1, 2, 3, ZERO]);
    match skip_value_at_depth(&mut cur, 0) {
        Ok(()) if cur.position() == 6 => {}
        other => f.failures.push(format!(
            "ext payload bytes consumed exactly: got {other:?}, pos {}",
            cur.position()
        )),
    }

    // Declared data length exceeding the remaining frame yields Truncated
    // before any slicing; the type byte makes the requirement N + 1 bytes.
    f.expect_err(
        "truncated ext8",
        walk_raw_body(&[EXT8, 5, 0x2a, 1, 2]), // needs 5 data + 1 type, has 2
        RawCursorError::Truncated,
    );
    f.expect_err(
        "truncated ext16",
        walk_raw_body(&[EXT16, 0, 10, 0x2a, 1]), // needs 10 data + 1 type, has 1
        RawCursorError::Truncated,
    );
    f.expect_err(
        "truncated ext32",
        walk_raw_body(&[EXT32, 0, 0, 0, 9, 0x2a, 1, 2]), // needs 9+1, has 2
        RawCursorError::Truncated,
    );
    // fixext markers have a fixed payload size: missing bytes are Truncated.
    f.expect_err(
        "truncated fixext4",
        walk_raw_body(&[FIXEXT4, 0x42, 1, 2]),
        RawCursorError::Truncated,
    );
    // fixext16 has a fixed 17-byte body (type + 16 payload): short payload
    // is Truncated.
    f.expect_err(
        "truncated fixext16",
        walk_raw_body(&[
            FIXEXT16, 0x42, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15,
        ]),
        RawCursorError::Truncated,
    );
    f.finish();
}

#[test]
fn unsigned_id_and_helpers() {
    let mut f = Failures::new(&[
        "fixint id",
        "uint8 id",
        "uint16 id",
        "uint32 id",
        "uint64 id",
        "negative fixint rejected",
        "int8 rejected",
        "string rejected",
        "empty truncated",
        "skip array value",
        "skip map value",
    ]);
    let mut cur = RawCursor::new(&[0x05, NIL]);
    match read_unsigned_id(&mut cur) {
        Ok(5) if cur.position() == 1 => {}
        other => f.failures.push(format!("fixint id: got {other:?}")),
    }
    let mut cur = RawCursor::new(&[0xcc, 0xff]);
    match read_unsigned_id(&mut cur) {
        Ok(255) => {}
        other => f.failures.push(format!("uint8 id: got {other:?}")),
    }
    let mut cur = RawCursor::new(&[0xcd, 0x01, 0x00]);
    match read_unsigned_id(&mut cur) {
        Ok(256) => {}
        other => f.failures.push(format!("uint16 id: got {other:?}")),
    }
    let mut cur = RawCursor::new(&[0xce, 0xff, 0xff, 0xff, 0xff]);
    match read_unsigned_id(&mut cur) {
        Ok(0xffff_ffff) => {}
        other => f.failures.push(format!("uint32 id: got {other:?}")),
    }
    let mut cur = RawCursor::new(&[0xcf, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff]);
    match read_unsigned_id(&mut cur) {
        Ok(u64::MAX) => {}
        other => f.failures.push(format!("uint64 id: got {other:?}")),
    }
    let mut cur = RawCursor::new(&[0xff]);
    match read_unsigned_id(&mut cur) {
        Err(RawCursorError::Malformed) => {}
        other => f
            .failures
            .push(format!("negative fixint rejected: {other:?}")),
    }
    let mut cur = RawCursor::new(&[0xd0, 0x01]);
    match read_unsigned_id(&mut cur) {
        Err(RawCursorError::Malformed) => {}
        other => f.failures.push(format!("int8 rejected: got {other:?}")),
    }
    let mut cur = RawCursor::new(&[0xa1, b'k']);
    match read_unsigned_id(&mut cur) {
        Err(RawCursorError::Malformed) => {}
        other => f.failures.push(format!("string rejected: got {other:?}")),
    }
    let mut cur = RawCursor::new(&[]);
    match read_unsigned_id(&mut cur) {
        Err(RawCursorError::Truncated) => {}
        other => f.failures.push(format!("empty truncated: got {other:?}")),
    }
    let mut cur = RawCursor::new(&[0x92, ZERO, ARRAY1, NIL]);
    match skip_value_at_depth(&mut cur, 0) {
        Ok(()) if cur.position() == 4 => {}
        other => f.failures.push(format!("skip array value: got {other:?}")),
    }
    let mut cur = RawCursor::new(&[MAP1, ZERO, 0xa1, b'v']);
    match skip_value_at_depth(&mut cur, 0) {
        Ok(()) if cur.position() == 4 => {}
        other => f.failures.push(format!("skip map value: got {other:?}")),
    }
    f.finish();
}

#[test]
fn true_scalar_accepted_at_root_and_nested() {
    // MessagePack `true` is marker 0xc3: a one-byte scalar that must be
    // accepted both as the root body and inside arrays/maps (as key and as
    // value), without adding depth.
    let mut f = Failures::new(&[
        "true at root",
        "true inside array",
        "true as map value",
        "true as map key",
        "true inside deep chain",
    ]);
    f.expect_ok("true at root", walk_raw_body(&[0xc3]));
    f.expect_ok("true inside array", walk_raw_body(&[ARRAY2, NIL, 0xc3]));
    f.expect_ok("true as map value", walk_raw_body(&[MAP1, ZERO, 0xc3]));
    f.expect_ok("true as map key", walk_raw_body(&[MAP1, 0xc3, ZERO]));
    // True as the leaf of a near-max-depth chain: still just a scalar.
    let mut deep_true = vec![ARRAY1; 255];
    deep_true.push(0xc3);
    f.expect_ok("true inside deep chain", walk_raw_body(&deep_true));
    f.finish();
}

#[test]
fn skip_value_at_depth_shares_the_physical_bound() {
    // The base depth of a structural skip joins the same ledger as the
    // caller's schema walk: the first container inside a skipped subtree
    // occupies level parent_depth + 1, scalars take no level, and pushing a
    // container at level > MAX_RAW_WIRE_DEPTH is DepthExceeded.
    let mut f = Failures::new(&[
        "base 255 scalar accepted",
        "base 255 one container accepted",
        "base 255 two containers refused",
        "base 256 scalar accepted",
        "base 256 one container refused",
        "base 256 map container refused",
        "scalar skip leaves position exact",
    ]);
    let mut cur = RawCursor::new(&[NIL]);
    f.expect_ok(
        "base 255 scalar accepted",
        skip_value_at_depth(&mut cur, 255),
    );

    // base 255: one nested container reaches exactly level 256 and is
    // accepted (the scalar leaf adds no level).
    let mut cur = RawCursor::new(&[ARRAY1, NIL]);
    f.expect_ok(
        "base 255 one container accepted",
        skip_value_at_depth(&mut cur, 255),
    );

    // base 255: the second nested container would be level 257 and is
    // rejected.
    let mut cur = RawCursor::new(&[ARRAY1, ARRAY1, NIL]);
    f.expect_err(
        "base 255 two containers refused",
        skip_value_at_depth(&mut cur, 255),
        RawCursorError::DepthExceeded,
    );

    // base 256: a scalar is accepted (no level), but even one container
    // (level 257) is rejected, for arrays and maps alike.
    let mut cur = RawCursor::new(&[NIL]);
    f.expect_ok(
        "base 256 scalar accepted",
        skip_value_at_depth(&mut cur, 256),
    );
    let mut cur = RawCursor::new(&[ARRAY1, NIL]);
    f.expect_err(
        "base 256 one container refused",
        skip_value_at_depth(&mut cur, 256),
        RawCursorError::DepthExceeded,
    );
    let mut cur = RawCursor::new(&[MAP1, ZERO, NIL]);
    f.expect_err(
        "base 256 map container refused",
        skip_value_at_depth(&mut cur, 256),
        RawCursorError::DepthExceeded,
    );

    // A base-256 scalar skip still consumes exactly its bytes.
    let mut cur = RawCursor::new(&[STR8, 2, b'a', b'b', NIL]);
    match skip_value_at_depth(&mut cur, 256) {
        Ok(()) if cur.position() == 4 => {}
        other => f.failures.push(format!(
            "scalar skip leaves position exact: got {other:?}, pos {}",
            cur.position()
        )),
    }

    if MAX_RAW_WIRE_DEPTH != 256 {
        f.failures.push(format!(
            "MAX_RAW_WIRE_DEPTH is {MAX_RAW_WIRE_DEPTH}, want 256"
        ));
    }
    f.finish();
}

#[test]
fn declared_child_count_shortage_is_truncated() {
    // Container counts are checked with safe arithmetic only; a declared
    // count whose children run past the frame fails incrementally on the
    // first missing child marker, not by a header-time minimum-bytes
    // precheck.
    let mut f = Failures::new(&[
        "array16 short",
        "map16 short",
        "array32 short",
        "map32 short",
        "fixarray short",
        "fixmap short",
        "map16 header alone parses",
        "huge declared count fails on first missing child",
    ]);
    // array16 declaring 5 elements, only 2 present.
    f.expect_err(
        "array16 short",
        walk_raw_body(&[0xdc, 0x00, 0x05, ZERO, ZERO]),
        RawCursorError::Truncated,
    );
    // map16 declaring 5 entries, only 2 complete entries present.
    f.expect_err(
        "map16 short",
        walk_raw_body(&[0xde, 0x00, 0x05, ZERO, NIL, ZERO, NIL]),
        RawCursorError::Truncated,
    );
    // array32 declaring 5 elements, only 1 present.
    f.expect_err(
        "array32 short",
        walk_raw_body(&[0xdd, 0x00, 0x00, 0x00, 0x05, ZERO]),
        RawCursorError::Truncated,
    );
    // map32 declaring 5 entries, only 1 complete entry present.
    f.expect_err(
        "map32 short",
        walk_raw_body(&[0xdf, 0x00, 0x00, 0x00, 0x05, ZERO, NIL]),
        RawCursorError::Truncated,
    );
    // fixarray declaring 3 elements, only 1 present.
    f.expect_err(
        "fixarray short",
        walk_raw_body(&[0x93, ZERO]),
        RawCursorError::Truncated,
    );
    // fixmap declaring 2 entries, only a key present (value missing).
    f.expect_err(
        "fixmap short",
        walk_raw_body(&[0x82, ZERO]),
        RawCursorError::Truncated,
    );
    // A declared map count parses at header time without any child bytes
    // present; the shortage surfaces only when a child is requested.
    let mut cur = RawCursor::new(&[0xde, 0x03, 0xe9]);
    match read_frame(&mut cur) {
        Ok(Frame::Map(1001)) => {}
        other => f
            .failures
            .push(format!("map16 header alone parses: got {other:?}")),
    }
    // A huge declared count over short input fails on the first missing
    // child, so traversal remains O(body length).
    f.expect_err(
        "huge declared count fails on first missing child",
        walk_raw_body(&[0xdd, 0xff, 0xff, 0xff, 0xff, ZERO]),
        RawCursorError::Truncated,
    );
    f.finish();
}

#[test]
fn storage_walk_rejects_duplicate_bin_field_keys_per_map() {
    // Root map `82 c4 01 01 01 c4 01 01 02`: field 1 twice (values 1 and 2).
    let duplicate = [0x82, 0xc4, 0x01, 0x01, 0x01, 0xc4, 0x01, 0x01, 0x02];
    assert_eq!(
        walk_storage_value(&duplicate),
        Err(RawCursorError::Malformed)
    );

    // The same duplicate record nested inside an array under a distinct key:
    // `81 c4 02 02 01 91 <duplicate>` must still be refused.
    let mut nested = vec![0x81, 0xc4, 0x02, 0x02, 0x01, 0x91];
    nested.extend_from_slice(&duplicate);
    assert_eq!(walk_storage_value(&nested), Err(RawCursorError::Malformed));

    // A nested map reusing the PARENT's field id is fine: only duplicates
    // inside the SAME map are rejected. Root `{BIN(1): {BIN(1): 2}}` =
    // `81 c4 01 01 81 c4 01 01 02`.
    let nested_distinct = [0x81, 0xc4, 0x01, 0x01, 0x81, 0xc4, 0x01, 0x01, 0x02];
    assert_eq!(walk_storage_value(&nested_distinct), Ok(()));

    // Distinct canonical keys keep passing.
    let distinct = [0x82, 0xc4, 0x01, 0x01, 0x00, 0xc4, 0x01, 0x02, 0x01];
    assert_eq!(walk_storage_value(&distinct), Ok(()));
}
