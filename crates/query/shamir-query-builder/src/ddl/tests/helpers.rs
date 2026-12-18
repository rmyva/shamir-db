//! Shared test helpers for DDL tests.

use shamir_query_types::batch::BatchOp;
use shamir_query_types::wire::codec::{wire_decode, wire_encode};

/// Encode a `BatchOp` through the numeric wire codec, decode it back and
/// assert equality, then return the decoded op for structural assertions.
pub(super) fn roundtrip(op: &BatchOp) -> BatchOp {
    let bytes = wire_encode(op).expect("serialize");
    let back: BatchOp = wire_decode(&bytes).expect("deserialize");
    assert_eq!(&back, op, "round-trip mismatch");
    back
}

/// Unwrap a `BatchOp` variant, naming the expected variant on mismatch.
macro_rules! expect_variant {
    ($op:expr, $variant:ident) => {
        match $op {
            shamir_query_types::batch::BatchOp::$variant(v) => v,
            other => panic!("expected BatchOp::{}, got {other:?}", stringify!($variant)),
        }
    };
}
pub(super) use expect_variant;
