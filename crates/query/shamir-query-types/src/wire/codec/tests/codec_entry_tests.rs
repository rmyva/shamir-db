//! The codec entry points against rmp-serde's nesting budget.

use crate::wire::codec::{wire_decode, wire_encode, wire_encoded_len};

// Depth-budget mirror evidence (rmp-serde 1.3.1 registry source
// `rmp-serde-1.3.1/src/decode.rs`):
// - `depth_count!` (decode.rs:51-61) decrements the 1024-slot budget and
//   restores it at container end; `deserialize_any` charges arrays
//   (decode.rs:558-574), maps (decode.rs:575-596), and ext values
//   (decode.rs:607-617).
// - `deserialize_enum` (decode.rs:665-683) reads the one-entry wrapper
//   map's length with `marker_to_len` and calls `visit_enum` WITHOUT
//   `depth_count!`, so a map-shaped enum decoded through serde's enum path
//   does not consume the mirror's map level.
// - The numeric wire's map-shaped enums bypass that path: `external_enum!`
//   (wire/codec/external_enum.rs) and the `WireCodec` enum derive
//   (shamir-wire-derive/src/lib.rs) both call `deserialize_any`, whose
//   map branch IS counted, so `scan_budget` agrees with rmp-serde for them.
//   A plain serde-derived enum with payload variants (e.g. `At` in
//   `read/clause/temporal.rs`) takes `deserialize_enum`; `scan_budget`
//   conservatively over-counts its wrapper map by one level (the 256-level
//   raw request preflight masks this on network paths).
#[test]
fn many_sibling_containers_do_not_exhaust_the_nesting_budget() {
    // rmp-serde's depth budget is a NESTING limit (restored when a container
    // ends): thousands of sibling containers are legal wire bytes.
    let value: Vec<Vec<u64>> = (0..3000u64).map(|index| vec![index, index + 1]).collect();
    let bytes = wire_encode(&value).unwrap();
    assert_eq!(wire_decode::<Vec<Vec<u64>>>(&bytes).unwrap(), value);
}

#[test]
fn the_encoded_length_is_that_of_the_bytes() {
    let value: Vec<(u64, String)> = [0usize, 31, 256, 70_000]
        .into_iter()
        .map(|len| (len as u64, "x".repeat(len)))
        .collect();
    let bytes = wire_encode(&value).unwrap();
    assert_eq!(wire_encoded_len(&value).unwrap(), bytes.len());
}
