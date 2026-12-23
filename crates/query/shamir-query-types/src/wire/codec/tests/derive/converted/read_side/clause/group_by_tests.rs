use crate::read::filter::Filter;
use crate::read::{FieldId, FieldTarget, GroupBy, IdPath, OutputSlot};
use crate::wire::codec::tests::derive::typed_error_contract::{self, Expected};
use crate::wire::codec::{wire_decode, wire_encode};
use shamir_types::mpack;

// Empty grouping fields and output slots; `having: None` is skipped.
// 5 bytes: map header + fields id/empty array + output_slots id/empty array.
const GROUP_EMPTY: &[u8] = &[0x82, 0x00, 0x90, 0x02, 0x90];
// One path with field id 1 and output slot 0; `having` is absent.
// 8 bytes: map header + fields id/[ [1] ] + output_slots id/[0].
const GROUP_ID_1: &[u8] = &[0x82, 0x00, 0x91, 0x91, 0x01, 0x02, 0x91, 0x00];

// Grouping fields plus the exact Filter::Eq oracle payload borrowed from filter/filter_tests.rs:232-240.
// 21 bytes: map header (1) + numeric fields entry (5) + having entry (12) + output_slots entry (3).
const GROUP_ID_1_HAVING_EQ: &[u8] = &[
    0x83, 0x00, 0x91, 0x91, 0x01, 0x01, 0x81, 0x00, 0x82, 0x00, 0x91, 0x01, 0x01, 0x81, 0x05, 0xa1,
    b'y', 0x02, 0x91, 0x00,
];

#[test]
fn group_by_empty_and_numeric_paths_have_exact_bytes() {
    let empty = GroupBy {
        fields: vec![],
        having: None,
        output_slots: vec![],
    };
    assert_eq!(wire_encode(&empty).unwrap(), GROUP_EMPTY);
    assert_eq!(wire_decode::<GroupBy>(GROUP_EMPTY).unwrap(), empty);

    let numeric = GroupBy {
        fields: vec![IdPath::new(vec![FieldId::new(1).unwrap()]).unwrap()],
        having: None,
        output_slots: vec![OutputSlot(0)],
    };
    assert_eq!(wire_encode(&numeric).unwrap(), GROUP_ID_1);
    assert_eq!(wire_decode::<GroupBy>(GROUP_ID_1).unwrap(), numeric);

    // The numeric serializer is mode-independent, so the plain serializer
    // emits the same numeric frame; a legacy named GroupBy map is still
    // rejected by the decoder below.
    assert_eq!(rmp_serde::to_vec_named(&numeric).unwrap(), GROUP_ID_1);
    let named = rmp_serde::to_vec_named(&mpack!({
        "fields": [["address", "city"]],
        "output_slots": [0]
    }))
    .unwrap();
    assert!(wire_decode::<GroupBy>(&named).is_err());
}

#[test]
fn group_by_numeric_paths_roundtrip_with_having() {
    let having = Filter::Eq {
        field: crate::read::FieldTarget::Source(
            IdPath::new(vec![FieldId::new(1).unwrap()]).unwrap(),
        ),
        value: crate::read::filter::FilterValue::String("y".into()),
    };
    let with_having = GroupBy {
        fields: vec![IdPath::new(vec![FieldId::new(1).unwrap()]).unwrap()],
        having: Some(having),
        output_slots: vec![OutputSlot(0)],
    };
    assert_eq!(wire_encode(&with_having).unwrap(), GROUP_ID_1_HAVING_EQ);
    assert_eq!(
        wire_decode::<GroupBy>(GROUP_ID_1_HAVING_EQ).unwrap(),
        with_having
    );
    // Filter field id remains 1; named Filter bytes are refused by the strict wire entry.
    assert!(wire_decode::<Filter>(&[0x81, 0xa2, b'o', b'p', 0xa2, b'e', b'q']).is_err());
}

// Design row 6: HAVING resolves a visible output label to `{0:C_o}` — the
// filter field itself is a `FieldTarget::Output(slot)` map, not a path.
// 20 bytes: map header (1) + fields id/[[1]] (4) + having id/Eq-on-{0:{0:0}}
// /{1:{1:true}} (11) + output_slots id/[0] (3).
const GROUP_ID_1_HAVING_OUTPUT_SLOT: &[u8] = &[
    0x83, 0x00, 0x91, 0x91, 0x01, 0x01, 0x81, 0x00, 0x82, 0x00, 0x81, 0x00, 0x00, 0x01, 0x81, 0x01,
    0xc3, 0x02, 0x91, 0x00,
];

#[test]
fn group_by_having_addresses_select_output_slot() {
    let with_having = GroupBy {
        fields: vec![IdPath::new(vec![FieldId::new(1).unwrap()]).unwrap()],
        having: Some(Filter::Eq {
            field: FieldTarget::Output(OutputSlot(0)),
            value: crate::read::filter::FilterValue::Bool(true),
        }),
        output_slots: vec![OutputSlot(0)],
    };
    assert_eq!(
        wire_encode(&with_having).unwrap(),
        GROUP_ID_1_HAVING_OUTPUT_SLOT
    );
    assert_eq!(
        wire_decode::<GroupBy>(GROUP_ID_1_HAVING_OUTPUT_SLOT).unwrap(),
        with_having
    );
}

#[test]
fn group_by_rejects_misaligned_and_duplicate_output_slots() {
    // One field ([1]) but ZERO declared slots: design row 6 requires the
    // one-to-one alignment, so this frame is refused. 7 bytes.
    assert_error(
        &[0x82, 0x00, 0x91, 0x91, 0x01, 0x02, 0x90],
        Expected::Decode,
    );
    // Two fields ([1] and [2]) declaring the SAME slot 0 twice: design row 6
    // prohibits duplicate output slots outright. 11 bytes.
    assert_error(
        &[
            0x83, 0x00, 0x92, 0x91, 0x01, 0x91, 0x02, 0x02, 0x92, 0x00, 0x00,
        ],
        Expected::Decode,
    );
    // The SAME field path ([1]) with the SAME slot 0 twice is likewise a
    // duplicate slot and must be refused on both decode and encode sides.
    assert_error(
        &[
            0x82, 0x00, 0x92, 0x91, 0x01, 0x91, 0x01, 0x02, 0x92, 0x00, 0x00,
        ],
        Expected::Decode,
    );
    let duplicate_same_path = GroupBy {
        fields: vec![
            IdPath::new(vec![FieldId::new(1).unwrap()]).unwrap(),
            IdPath::new(vec![FieldId::new(1).unwrap()]).unwrap(),
        ],
        having: None,
        output_slots: vec![OutputSlot(0), OutputSlot(0)],
    };
    assert!(wire_encode(&duplicate_same_path).is_err());
    // Distinct slots aligned one-to-one with distinct fields still roundtrip.
    let aligned = GroupBy {
        fields: vec![
            IdPath::new(vec![FieldId::new(1).unwrap()]).unwrap(),
            IdPath::new(vec![FieldId::new(2).unwrap()]).unwrap(),
        ],
        having: None,
        output_slots: vec![OutputSlot(0), OutputSlot(1)],
    };
    let bytes = wire_encode(&aligned).unwrap();
    assert_eq!(wire_decode::<GroupBy>(&bytes).unwrap(), aligned);
}

#[test]
fn group_by_rejects_duplicate_member_zero() {
    // Map {0: [[1]], 0: [[2]], 2: [0]} — the fields member 0 appears twice;
    // design row "all new DTOs are closed" refuses duplicate decoded keys.
    // 12 bytes.
    assert_error(
        &[
            0x83, 0x00, 0x91, 0x91, 0x01, 0x00, 0x91, 0x91, 0x02, 0x02, 0x91, 0x00,
        ],
        Expected::Decode,
    );
}

#[test]
fn group_by_serialize_refuses_misaligned_and_slot_reuse_but_keeps_aligned() {
    // `GroupBy::new` has no Select-list/ordinal context, so it cannot invent
    // output slots: a nonempty group-by with empty `output_slots` is exactly
    // the misaligned DTO design row 6 forbids — wire_encode must refuse it.
    let unaligned = GroupBy::new(vec![IdPath::new(vec![FieldId::new(1).unwrap()]).unwrap()]);
    assert!(wire_encode(&unaligned).is_err());

    // Slot reused for a DIFFERENT field is refused on encode too.
    let reused_differently = GroupBy {
        fields: vec![
            IdPath::new(vec![FieldId::new(1).unwrap()]).unwrap(),
            IdPath::new(vec![FieldId::new(2).unwrap()]).unwrap(),
        ],
        having: None,
        output_slots: vec![OutputSlot(0), OutputSlot(0)],
    };
    assert!(wire_encode(&reused_differently).is_err());

    // The same shape once aligned (one slot per field) encodes and round-trips.
    let aligned = GroupBy {
        fields: reused_differently.fields,
        having: None,
        output_slots: vec![OutputSlot(0), OutputSlot(1)],
    };
    let bytes = wire_encode(&aligned).unwrap();
    assert_eq!(wire_decode::<GroupBy>(&bytes).unwrap(), aligned);
}

fn assert_error(bytes: &[u8], expected: Expected) {
    let error = wire_decode::<GroupBy>(bytes).expect_err("invalid GroupBy frame decoded");
    assert!(
        typed_error_contract::matches(&error, expected),
        "{bytes:02x?}: {error:?}, expected {expected:?}"
    );
}

#[test]
fn group_by_rejects_unknown_member_and_non_map_struct_frames() {
    // `fields`, `having` and `output_slots` are declared ids 0, 1 and 2; id 3 is unknown.
    // 5 bytes: map header + fields id/empty array + unknown id 3/nil.
    assert_error(&[0x82, 0x00, 0x90, 0x03, 0xc0], Expected::Decode);
    // 1 byte: nil token where a struct map is expected.
    assert_error(&[0xc0], Expected::Decode);
}

#[test]
fn group_by_rejects_empty_paths() {
    // An empty field path is not a valid IdPath.
    assert_error(
        &[0x82, 0x00, 0x91, 0x90, 0x02, 0x91, 0x00],
        Expected::Decode,
    );
}
