use crate::read::{FieldId, NavStep, OpSlot, OutputSlot, RefStep};
use crate::wire::codec::{wire_decode, wire_encode};

#[test]
fn query_reference_steps_match_worked_numeric_shape() {
    let reference = RefStep {
        op: OpSlot(0),
        steps: vec![
            NavStep::Index(0),
            NavStep::Field(FieldId::new(17).unwrap()),
            NavStep::Field(FieldId::new(300).unwrap()),
        ],
    };
    let bytes = wire_encode(&reference).unwrap();
    assert_eq!(
        bytes,
        [
            0x82, 0x00, 0x00, 0x01, 0x93, 0x81, 0x01, 0x00, 0x81, 0x00, 0x11, 0x81, 0x00, 0xcd,
            0x01, 0x2c
        ]
    );
    let mut with_trailing = bytes.clone();
    with_trailing.push(0xc0);
    assert!(wire_decode::<RefStep>(&with_trailing).is_err());
    assert_eq!(wire_decode::<RefStep>(&bytes).unwrap(), reference);
}

#[test]
fn navigation_steps_reject_named_unknown_duplicate_and_wrong_shapes() {
    assert!(wire_decode::<NavStep>(&[0x81, 0xa1, b'0', 0x11]).is_err());
    assert!(wire_decode::<NavStep>(&[0x81, 0x07, 0x00]).is_err());
    assert!(wire_decode::<NavStep>(&[0x82, 0x00, 0x11, 0x01, 0x00]).is_err());
    assert!(wire_decode::<NavStep>(&[0xd0, 0x02]).is_err());
}

#[test]
fn navigation_steps_carry_negative_from_end_indexes() {
    // Row-10 value navigation: `{1: i64}` with a negative payload is the
    // negative-from-end index carried by `NavStep::IndexFromEnd`.
    let step = NavStep::IndexFromEnd(-1);
    assert_eq!(wire_encode(&step).unwrap(), [0x81, 0x01, 0xff]);
    assert_eq!(wire_decode::<NavStep>(&[0x81, 0x01, 0xff]).unwrap(), step);
    assert_eq!(
        wire_decode::<NavStep>(&[0x81, 0x01, 0x05]).unwrap(),
        NavStep::Index(5)
    );
    // Non-integer index payloads stay rejected.
    assert!(wire_decode::<NavStep>(&[0x81, 0x01, 0xc0]).is_err());
    assert!(wire_decode::<NavStep>(&[0x81, 0x01, 0xa1, b'x']).is_err());
}

#[test]
fn reference_steps_reject_negative_indexes_in_both_directions() {
    // Row-7 query references keep a strictly unsigned index: decoding a
    // negative `{1: i64}` step and encoding `IndexFromEnd` both fail.
    assert!(wire_decode::<RefStep>(&[0x82, 0x00, 0x00, 0x01, 0x91, 0x81, 0x01, 0xff]).is_err());
    let reference = RefStep {
        op: OpSlot(0),
        steps: vec![NavStep::IndexFromEnd(-1)],
    };
    assert!(wire_encode(&reference).is_err());
}

#[test]
fn reference_steps_reject_named_unknown_duplicate_and_signed_ids() {
    assert!(wire_decode::<RefStep>(&[0x82, 0xa2, b'o', b'p', 0x00, 0x01, 0x90]).is_err());
    assert!(wire_decode::<RefStep>(&[0x82, 0x00, 0x00, 0x01, 0x90, 0x02, 0x00]).is_err());
    assert!(wire_decode::<RefStep>(&[0x83, 0x00, 0x00, 0x01, 0x90, 0x01, 0x90]).is_err());
    assert!(wire_decode::<RefStep>(&[0x82, 0xd0, 0x00, 0x01, 0x90]).is_err());
}

#[test]
fn projected_and_nested_steps_use_unsigned_slots() {
    let projected = NavStep::ProjectedColumn(OutputSlot(4));
    assert_eq!(wire_encode(&projected).unwrap(), [0x81, 0x04, 0x04]);
    assert_eq!(
        wire_decode::<NavStep>(&[0x81, 0x04, 0x04]).unwrap(),
        projected
    );
    assert_eq!(
        wire_decode::<NavStep>(&[0x81, 0x06, 0x02]).unwrap(),
        NavStep::NestedResult(OpSlot(2))
    );
    assert!(wire_decode::<NavStep>(&[0x81, 0x06, 0xd0, 0x02]).is_err());
}

#[test]
fn reference_steps_reject_signed_positive_index_markers() {
    // Design §7: `{1: U}` — a signed positive marker (`d0 05` = i8 5) must be
    // refused for the query-reference index even though row-10 value
    // navigation admits signed `{1: i64}` steps.
    assert!(
        wire_decode::<RefStep>(&[0x82, 0x00, 0x00, 0x01, 0x91, 0x81, 0x01, 0xd0, 0x05]).is_err()
    );
    // The unsigned form of the same step still decodes.
    let unsigned = [0x82, 0x00, 0x00, 0x01, 0x91, 0x81, 0x01, 0x05];
    let decoded = wire_decode::<RefStep>(&unsigned).unwrap();
    assert_eq!(
        decoded,
        RefStep {
            op: OpSlot(0),
            steps: vec![NavStep::Index(5)],
        }
    );
    // Signed markers stay refused on projected-column and nested-result slots.
    assert!(
        wire_decode::<RefStep>(&[0x82, 0x00, 0x00, 0x01, 0x91, 0x81, 0x04, 0xd0, 0x02]).is_err()
    );
    assert!(
        wire_decode::<RefStep>(&[0x82, 0x00, 0x00, 0x01, 0x91, 0x81, 0x06, 0xd0, 0x02]).is_err()
    );
}
