use crate::filter::FilterValue;
use crate::read::{
    with_local_field_ids, BindingSlot, FieldId, FieldTarget, IdPath, NavStep, OpSlot, OutputSlot,
    RefStep, LOCAL_FIELD_ID_END, LOCAL_FIELD_ID_FLOOR, RESERVED_ABSENT_FIELD_ID_FLOOR,
};
use crate::wire::codec::{wire_decode, wire_encode};
use crate::write::DVal;

#[test]
fn field_ids_are_unsigned_nonzero_and_paths_are_arrays() {
    let id = FieldId::new(300).unwrap();
    let path = IdPath::new(vec![id]).unwrap();
    let encoded = wire_encode(&path).unwrap();
    assert_eq!(encoded, [0x91, 0xcd, 0x01, 0x2c]);
    assert_eq!(wire_decode::<IdPath>(&encoded).unwrap(), path);
    assert!(wire_decode::<FieldId>(&[0]).is_err());
    assert!(wire_decode::<IdPath>(&[0x80]).is_err());
    assert!(wire_decode::<IdPath>(&[0xc4, 0x01, 0x01]).is_err());
    assert!(wire_decode::<IdPath>(&[0x91, 0x00]).is_err());
    assert!(wire_decode::<IdPath>(&[0x91, 0xd0, 0x01]).is_err());
    assert!(wire_decode::<IdPath>(&[0x91, 0xa1, b'1']).is_err());
    assert!(wire_decode::<IdPath>(&[0x81, 0x01, 0x02]).is_err());
}

#[test]
fn field_targets_use_strict_numeric_wire_shapes() {
    let source = FieldTarget::Source(IdPath::new(vec![FieldId::new(300).unwrap()]).unwrap());
    let output = FieldTarget::Output(OutputSlot(7));
    let identity = FieldTarget::RecordIdentity;

    assert_eq!(wire_encode(&source).unwrap(), [0x91, 0xcd, 0x01, 0x2c]);
    assert_eq!(wire_encode(&output).unwrap(), [0x81, 0x00, 0x07]);
    assert_eq!(wire_encode(&identity).unwrap(), [0x81, 0x01, 0xc0]);
    assert_eq!(
        wire_decode::<FieldTarget>(&[0x91, 0xcd, 0x01, 0x2c]).unwrap(),
        source
    );
    assert_eq!(
        wire_decode::<FieldTarget>(&[0x81, 0x00, 0x07]).unwrap(),
        output
    );
    assert_eq!(
        wire_decode::<FieldTarget>(&[0x81, 0x01, 0xc0]).unwrap(),
        identity
    );
}

#[test]
fn field_targets_refuse_noncanonical_shapes() {
    for bytes in [
        &[0x80][..],       // empty source path
        &[0x91, 0x00][..], // zero field id
        &[0x91, 0xff][..], // signed field id
        &[0x81, 0xa6, b'S', b'o', b'u', b'r', b'c', b'e'][..],
        &[0x81, 0x02, 0xc0][..],             // unknown target id
        &[0x81, 0x00, 0x07, 0x01, 0x00][..], // trailing map member
        &[0x81, 0x01, 0x00][..],             // wrong identity payload
        &[0x81, 0xff, 0x07][..],             // signed target id
    ] {
        assert!(
            wire_decode::<FieldTarget>(bytes).is_err(),
            "accepted {bytes:02x?}"
        );
    }
}

#[test]
fn binding_slots_reject_signed_markers_on_the_wire() {
    // Unsigned marker forms (fixint and uint8) still decode.
    assert_eq!(wire_decode::<BindingSlot>(&[0x01]).unwrap(), BindingSlot(1));
    assert_eq!(
        wire_decode::<BindingSlot>(&[0xcc, 0x05]).unwrap(),
        BindingSlot(5)
    );
    // Signed positive markers (`d0` = int8) are refused: binding slots are
    // unsigned-only per design §7 (`B` = unsigned).
    assert!(wire_decode::<BindingSlot>(&[0xd0, 0x01]).is_err());
    assert!(wire_decode::<BindingSlot>(&[0xd0, 0x05]).is_err());
    assert!(wire_decode::<BindingSlot>(&[0xd1, 0x00, 0x01]).is_err());
    // Shortest-unsigned serialization is unchanged.
    assert_eq!(wire_encode(&BindingSlot(1)).unwrap(), [0x01]);
}

/// Every value that can carry a field id, with this one.
fn carriers(id: FieldId) -> [Result<Vec<u8>, String>; 5] {
    let path = IdPath::new(vec![id]).unwrap();
    let encoded = |value: &FilterValue| wire_encode(value).map_err(|error| error.to_string());
    let row = DVal::Map([(id, DVal::Int(1))].into_iter().collect());
    [
        wire_encode(&path).map_err(|error| error.to_string()),
        encoded(&FilterValue::FieldRef {
            path: FieldTarget::Source(path),
        }),
        encoded(&FilterValue::QueryRef {
            reference: RefStep {
                op: OpSlot(0),
                steps: vec![NavStep::Index(0), NavStep::Field(id)],
            },
        }),
        encoded(&FilterValue::LiteralKey { key: id }),
        // The keys of a record are written by a codec of their own.
        wire_encode(&row).map_err(|error| error.to_string()),
    ]
}

#[test]
fn a_local_field_id_is_no_part_of_the_wire() {
    for id in [LOCAL_FIELD_ID_FLOOR, LOCAL_FIELD_ID_END - 1] {
        let id = FieldId::new(id).unwrap();
        assert!(id.is_local() && id.is_reserved_absent());
        for refused in carriers(id) {
            let error = refused.unwrap_err();
            assert!(error.contains("a program without a server"), "{error}");
        }
        // What was written with leave is read with leave only.
        let written = with_local_field_ids(|| carriers(id)).map(Result::unwrap);
        let [path, field, reference, key, row] = &written;
        let is_read = || {
            let values = [field, reference, key];
            [
                wire_decode::<IdPath>(path).is_ok(),
                values.map(|value| wire_decode::<FilterValue>(value).is_ok()) == [true; 3],
                wire_decode::<DVal>(row).is_ok(),
            ]
        };
        assert_eq!(is_read(), [false; 3]);
        assert_eq!(with_local_field_ids(is_read), [true; 3]);
        assert!(carriers(id).iter().all(Result::is_err), "the leave ended");
    }
}

#[test]
fn the_ids_beside_the_local_ones_are_as_before() {
    for id in [
        1,
        1 << 62,
        RESERVED_ABSENT_FIELD_ID_FLOOR,
        LOCAL_FIELD_ID_FLOOR - 1,
        LOCAL_FIELD_ID_END,
        u64::MAX,
    ] {
        let id = FieldId::new(id).unwrap();
        assert!(!id.is_local());
        let [path, ..] = carriers(id).map(Result::unwrap);
        let read: IdPath = wire_decode(&path).unwrap();
        assert_eq!(read.segments(), [id]);
    }
}
