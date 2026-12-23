//! Tests for `val::cond` — verified against exact wire shape and round-tripped
//! through msgpack.

use shamir_query_types::filter::{Cond, Filter, FilterValue};
use shamir_query_types::read::{FieldId, FieldTarget, IdPath};

use crate::val::*;

/// Deterministic test dictionary: every spelling maps to a stable nonzero
/// `FieldId` (FNV-1a), mirroring a repo-published dump without network I/O.
fn fid(name: &str) -> FieldId {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in name.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    FieldId::new(hash).expect("FNV-1a hash must be nonzero")
}

fn path(segments: &[&str]) -> FieldTarget {
    FieldTarget::Source(
        IdPath::new(segments.iter().map(|s| fid(s)).collect()).expect("nonempty path"),
    )
}

/// `$cond` payloads embed a `Filter` whose `IdPath` refuses the named
/// msgpack encoding (FK1), so assert exact structure plus a canonical wire
/// encode/decode round trip instead of a named literal block.
fn assert_wire(fv: FilterValue, expected: FilterValue) {
    let bytes = shamir_query_types::wire::codec::wire_encode(&fv).expect("wire encode");
    let back: FilterValue =
        shamir_query_types::wire::codec::wire_decode(&bytes).expect("wire decode");
    assert_eq!(back, expected, "wire shape mismatch");
    let again = shamir_query_types::wire::codec::wire_encode(&back).expect("re-encode");
    assert_eq!(again, bytes, "round-trip mismatch");
}

#[test]
fn cond_basic() {
    // Structural: built via val::cond must equal hand-built DTO.
    let condition = Filter::Eq {
        field: path(&["active"]),
        value: lit(true),
    };
    let built = cond(condition.clone(), lit("yes"), lit("no"));
    let hand = FilterValue::Cond {
        cond: Box::new(Cond::new(condition, lit("yes"), lit("no"))),
    };
    assert_eq!(built, hand);

    // Wire shape.
    assert_wire(
        built,
        FilterValue::Cond {
            cond: Box::new(Cond::new(
                Filter::Eq {
                    field: path(&["active"]),
                    value: lit(true),
                },
                lit("yes"),
                lit("no"),
            )),
        },
    );
}

#[test]
fn cond_with_comparison() {
    let condition = Filter::Gte {
        field: path(&["score"]),
        value: lit(100_i64),
    };
    assert_wire(
        cond(condition, lit("vip"), lit("regular")),
        FilterValue::Cond {
            cond: Box::new(Cond::new(
                Filter::Gte {
                    field: path(&["score"]),
                    value: lit(100_i64),
                },
                lit("vip"),
                lit("regular"),
            )),
        },
    );
}

#[test]
fn switch_case_matches_manual_nesting() {
    // Same vip/regular/newbie scenario as `cond_nested_else`, built via
    // `switch_case` instead of hand-nesting — must be structurally identical.
    let vip_cond = Filter::Gte {
        field: path(&["score"]),
        value: lit(100_i64),
    };
    let regular_cond = Filter::Gte {
        field: path(&["score"]),
        value: lit(50_i64),
    };

    let built = switch_case(
        vec![
            (vip_cond.clone(), lit("vip")),
            (regular_cond.clone(), lit("regular")),
        ],
        lit("newbie"),
    );

    let hand = cond(
        vip_cond,
        lit("vip"),
        cond(regular_cond, lit("regular"), lit("newbie")),
    );

    assert_eq!(built, hand);

    assert_wire(
        built,
        FilterValue::Cond {
            cond: Box::new(Cond::new(
                Filter::Gte {
                    field: path(&["score"]),
                    value: lit(100_i64),
                },
                lit("vip"),
                FilterValue::Cond {
                    cond: Box::new(Cond::new(
                        Filter::Gte {
                            field: path(&["score"]),
                            value: lit(50_i64),
                        },
                        lit("regular"),
                        lit("newbie"),
                    )),
                },
            )),
        },
    );
}

#[test]
fn cond_nested_else() {
    // Outer cond's else branch is itself a cond.
    let inner_cond = Filter::Gte {
        field: path(&["score"]),
        value: lit(50_i64),
    };
    let inner = cond(inner_cond, lit("regular"), lit("newbie"));

    let outer_cond = Filter::Gte {
        field: path(&["score"]),
        value: lit(100_i64),
    };
    assert_wire(
        cond(outer_cond, lit("vip"), inner),
        FilterValue::Cond {
            cond: Box::new(Cond::new(
                Filter::Gte {
                    field: path(&["score"]),
                    value: lit(100_i64),
                },
                lit("vip"),
                FilterValue::Cond {
                    cond: Box::new(Cond::new(
                        Filter::Gte {
                            field: path(&["score"]),
                            value: lit(50_i64),
                        },
                        lit("regular"),
                        lit("newbie"),
                    )),
                },
            )),
        },
    );
}
