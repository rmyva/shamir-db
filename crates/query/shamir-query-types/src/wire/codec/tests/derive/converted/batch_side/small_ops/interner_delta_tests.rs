use crate::batch::InternerDelta;
use crate::wire::codec::tests::derive::typed_error_contract::{self, Expected};
use crate::wire::codec::{wire_decode, wire_encode};

// Field ids: 0 epoch (u64), 1 entries (Vec<(u64, String)>; tuples are arrays;
// no defaults, no skips — every frame round trips).
// 9 bytes; recount 1: 1 header + 2 (key + epoch) + 1 key + 5 (array + tuple
// [1, "a"]); recount 2: 9 tokens counted from the literal.
const ONE_ENTRY: &[u8] = &[0x82, 0x00, 0x03, 0x01, 0x91, 0x92, 0x01, 0xa1, b'a'];

#[test]
fn interner_delta_exact_bytes_round_trip_and_plain_serde() {
    let value = InternerDelta {
        epoch: 3,
        entries: vec![(1, "a".into())],
    };
    assert_eq!(wire_encode(&value).unwrap(), ONE_ENTRY);
    assert_eq!(wire_decode::<InternerDelta>(ONE_ENTRY).unwrap(), value);
    let named = rmp_serde::to_vec_named(&value).unwrap();
    assert_eq!(
        rmp_serde::from_slice::<InternerDelta>(&named).unwrap(),
        value
    );
    assert_eq!(
        rmp_serde::to_vec_named(&rmp_serde::from_slice::<InternerDelta>(&named).unwrap()).unwrap(),
        named
    );
    // Empty entries array (no skip attribute: it is written and round trips).
    // 5 bytes; recount 1: 1 + 2 + 1 + 1 (empty array); recount 2: token count.
    let empty = InternerDelta {
        epoch: 3,
        entries: Vec::new(),
    };
    let empty_bytes = [0x82, 0x00, 0x03, 0x01, 0x90];
    assert_eq!(wire_encode(&empty).unwrap(), &empty_bytes[..]);
    assert_eq!(wire_decode::<InternerDelta>(&empty_bytes).unwrap(), empty);
}

#[test]
fn interner_delta_epoch_boundaries_exact_frames_and_round_trips() {
    // Frame = {0: epoch, 1: []} = 0x82, 0x00, suffix, 0x01, 0x90
    // = 4 + suffix_len bytes; suffix widths hand-derived per entry.
    let boundaries: [(u64, usize, &[u8]); 10] = [
        (0, 1, &[0x00][..]),                                     // positive fixint
        (127, 1, &[0x7f][..]),                                   // positive fixint
        (128, 2, &[0xcc, 0x80][..]),                             // uint8
        (255, 2, &[0xcc, 0xff][..]),                             // uint8
        (256, 3, &[0xcd, 0x01, 0x00][..]),                       // uint16
        (65_535, 3, &[0xcd, 0xff, 0xff][..]),                    // uint16
        (65_536, 5, &[0xce, 0x00, 0x01, 0x00, 0x00][..]),        // uint32
        (4_294_967_295, 5, &[0xce, 0xff, 0xff, 0xff, 0xff][..]), // uint32
        (
            4_294_967_296,
            9,
            &[0xcf, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x00][..],
        ), // uint64
        (
            u64::MAX,
            9,
            &[0xcf, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff][..],
        ), // uint64
    ];
    for (v, suffix_len, suffix) in boundaries {
        let value = InternerDelta {
            epoch: v,
            entries: Vec::new(),
        };
        let mut expected = vec![0x82, 0x00];
        expected.extend_from_slice(suffix);
        expected.extend_from_slice(&[0x01, 0x90]);
        assert_eq!(expected.len(), 4 + suffix_len, "u64 {v} width");
        assert_eq!(wire_encode(&value).unwrap(), &expected[..], "u64 {v}");
        assert_eq!(wire_decode::<InternerDelta>(&expected).unwrap(), value);
    }
}

#[test]
fn interner_delta_reject_frames_derive_their_classes_from_the_real_paths() {
    fn reject(bytes: &[u8], expected: Expected) {
        let error = wire_decode::<InternerDelta>(bytes).expect_err("invalid frame decoded");
        assert!(
            typed_error_contract::matches(&error, expected),
            "{bytes:02x?}: {error:?}, expected {expected:?}"
        );
    }
    // Wrong member type: string where the epoch u64 is expected -> Decode.
    reject(&[0x82, 0x00, 0xa1, b'x', 0x01, 0x90], Expected::Decode);
    // Wrong member type: integer array where the entries array of
    // (u64, String) tuples is expected -> Decode.
    reject(
        &[0x82, 0x00, 0x03, 0x01, 0x91, 0x91, 0x01],
        Expected::Decode,
    );
    // Trailing bytes after the full frame -> Decode.
    reject(&[ONE_ENTRY, &[0xff][..]].concat(), Expected::Decode);
    // Scalar where a struct map is expected -> Decode.
    reject(&[0x01], Expected::Decode);
    // Positional array -> PositionalStruct.
    let error = crate::wire::codec::wire_decode::<InternerDelta>(&[0x92, 0x03, 0x90])
        .expect_err("positional decoded");
    assert!(matches!(
        error,
        crate::wire::codec::StrictIdsError::PositionalStruct
    ));
}

// Derive anchors: InternerDelta is ops/batch/core/interner_delta.rs:20-24
// (plain derives, no deny, no defaults); indexed struct keys via
// wire/codec/indexed_keys.rs:74-97; tuples as arrays via
// indexed_keys.rs serialize_tuple -> IndexedSeq.
