//! Mutation helpers for the wasm_function hostile-input lane (subset of
//! the bindings lane helpers, copied to keep every item private).

use shamir_types::types::value::QueryValue;

/// Complete, encoder-produced nesting: the one-element fixarray header AND
/// the scalar terminator are both PARSED out of real `QueryValue::to_bytes`
/// output for `List([Null])` — no hand-typed header or seed byte.
///
/// CORRECTION: the previous builder (`vec![0x91; depth]`) produced a
/// TRUNCATED payload — 8192 nested array headers with no final child byte —
/// so a decoder with NO depth cap still "refused" it, but only via EOF.
/// That made the depth oracle a false positive. This builder emits a fully
/// valid, complete deeply nested value: `depth` repetitions of the actual
/// encoder header followed by the actual encoded leaf, so a decode refusal
/// can only be a genuine depth/type refusal, never EOF.
pub(crate) fn nested_fixarray(depth: usize) -> Vec<u8> {
    let one = QueryValue::List(vec![QueryValue::Null])
        .to_bytes()
        .expect("canonical encode of List([Null])")
        .to_vec();
    // Derive the header extent from the REAL encoder bytes: a fixarray
    // header is a single byte (0x90..=0x9f, count in the low nibble). If
    // the encoder ever switches to a wider array16/array32 form, stop with
    // an assertion instead of guessing an extent.
    let (&header, terminator) = one.split_first().expect("non-empty encoder output");
    assert!(
        (0x90..=0x9f).contains(&header) && header & 0x0f == 1,
        "unexpected encoder output for List([Null]) (expected a one-element \
         fixarray header): {one:02x?}"
    );
    assert!(
        !terminator.is_empty(),
        "scalar terminator missing from encoder output for List([Null]): {one:02x?}"
    );
    let mut out = vec![header; depth];
    out.extend_from_slice(terminator);
    out
}
