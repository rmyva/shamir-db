use shamir_types::mpack;

use crate::batch::{BatchOp, QueryEntry};
use crate::filter::{FieldId, Filter, FilterValue, IdPath};
use crate::read::{FieldTarget, OpSlot, ReadQuery};
use crate::wire::codec::{wire_decode, wire_encode};

fn when_entry(abort_on_skip: bool) -> QueryEntry {
    QueryEntry {
        op: BatchOp::Read(ReadQuery::new("items")),
        return_result: true,
        after: Vec::new(),
        when: Some(Filter::Eq {
            field: FieldTarget::Source(IdPath::new(vec![FieldId::new(1).unwrap()]).unwrap()),
            value: FilterValue::Int(1),
        }),
        abort_on_skip,
    }
}

fn plain_entry(abort_on_skip: bool) -> QueryEntry {
    QueryEntry {
        when: None,
        ..when_entry(abort_on_skip)
    }
}

// Hand-derived numeric QueryEntry members: op=0, return_result=1, after=2,
// when=3, abort_on_skip=4. BatchOp::Read is variant 0; ReadQuery::new("items")
// serializes members 0 (table) and 1 (Select::all() = {0:[0], 1:false}).
const OP_READ_ITEMS: &[u8] = &[
    0x81, 0x00, 0x82, 0x00, 0xa5, b'i', b't', b'e', b'm', b's', 0x01, 0x82, 0x00, 0x91, 0x00, 0x01,
    0xc2,
];

#[test]
fn false_flag_omits_member_four_from_numeric_bytes() {
    let entry = plain_entry(false);
    let expected: Vec<u8> = [0x82, 0x00]
        .iter()
        .copied()
        .chain(OP_READ_ITEMS.iter().copied())
        .chain([0x01, 0xc3])
        .collect();
    assert_eq!(wire_encode(&entry).unwrap(), expected);
    assert_eq!(wire_decode::<QueryEntry>(&expected).unwrap(), entry);
}

#[test]
fn true_flag_is_member_four_at_entry_level() {
    let entry = plain_entry(true);
    let expected: Vec<u8> = [0x83, 0x00]
        .iter()
        .copied()
        .chain(OP_READ_ITEMS.iter().copied())
        .chain([0x01, 0xc3, 0x04, 0xc3])
        .collect();
    assert_eq!(wire_encode(&entry).unwrap(), expected);
    assert_eq!(wire_decode::<QueryEntry>(&expected).unwrap(), entry);
    // The flag must not leak into the operation payload: the standalone op
    // map carries only the read payload and still decodes as a Read.
    let op = wire_decode::<BatchOp>(OP_READ_ITEMS).unwrap();
    assert!(matches!(op, BatchOp::Read(_)));
}

#[test]
fn non_boolean_flag_is_rejected() {
    // Wire-format test exception: this deliberately raw numeric map is
    // malformed input from a peer, not a value serialized from the current
    // QueryEntry type.
    let mut raw = vec![0x82, 0x00];
    raw.extend_from_slice(OP_READ_ITEMS);
    raw.extend_from_slice(&[0x04, 0xa4, b't', b'r', b'u', b'e']);
    assert!(wire_decode::<QueryEntry>(&raw).is_err());
}

#[test]
fn pre_flag_wire_shape_defaults_to_false() {
    // Wire-format test exception: keep this raw pre-flag numeric payload as
    // an independent compatibility fixture; do not build it by serializing
    // the current QueryEntry, which would make the defaulting oracle circular.
    let old_wire_shape: Vec<u8> = [0x82, 0x00]
        .iter()
        .copied()
        .chain(OP_READ_ITEMS.iter().copied())
        .chain([0x01, 0xc3])
        .collect();
    let entry = wire_decode::<QueryEntry>(&old_wire_shape).expect("decode pre-flag entry");

    assert!(!entry.abort_on_skip);
    assert!(entry.when.is_none());

    // A `when` member carrying a retired named filter map must be refused.
    let named_when = mpack!({
        "from": "items",
        "when": {
            "op": "eq",
            "field": ["enabled"],
            "value": true
        }
    });
    let bytes = rmp_serde::to_vec_named(&named_when).expect("serialize retired wire shape");
    assert!(rmp_serde::from_slice::<QueryEntry>(&bytes).is_err());
}

#[test]
fn when_guard_round_trips_through_numeric_member_three() {
    let entry = when_entry(false);
    // Filter::Eq is variant 0 with members field=0, value=1; the source path
    // [1] is a one-element array and FilterValue::Int(1) is variant 2.
    let filter: &[u8] = &[
        0x81, 0x00, 0x82, 0x00, 0x82, 0x00, 0x91, 0x01, 0x02, 0x81, 0x02, 0x01,
    ];
    let expected: Vec<u8> = [0x83, 0x00]
        .iter()
        .copied()
        .chain(OP_READ_ITEMS.iter().copied())
        .chain([0x01, 0xc3, 0x03])
        .chain(filter.iter().copied())
        .collect();
    assert_eq!(wire_encode(&entry).unwrap(), expected);
    assert_eq!(wire_decode::<QueryEntry>(&expected).unwrap(), entry);
}

#[test]
fn after_slots_stay_numeric_op_slots() {
    let entry = QueryEntry {
        after: vec![OpSlot(2)],
        ..plain_entry(false)
    };
    let encoded = wire_encode(&entry).unwrap();
    let back = wire_decode::<QueryEntry>(&encoded).unwrap();
    assert_eq!(back.after, vec![OpSlot(2)]);
}
