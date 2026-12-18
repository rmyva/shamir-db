use shamir_types::mpack;
use shamir_types::types::value::Value;

use super::try_deintern_map;
use crate::interner_cache::FieldMap;

#[test]
fn malformed_id_rows_are_not_partial_records() {
    let fields = FieldMap::new();
    fields.insert_entry("first", 1);
    fields.insert_entry("second", 2);
    let malformed: &[&[u8]] = &[
        &[0x81],
        &[0x82, 0xc4, 1, 1, 42],
        &[0x81, 0xc4, 1, 1, 0x81, 0xc4, 1, 2],
        // Nested array and map headers promise more elements than supplied.
        &[0x81, 0xc4, 1, 1, 0x92, 42],
        &[0x81, 0xc4, 1, 1, 0x82, 0xc4, 1, 2, 42],
        // A complete nested map with a non-canonical three-byte id key.
        &[0x81, 0xc4, 1, 1, 0x81, 0xc4, 3, 1, 2, 3, 42],
        &[0x81, 0xc4, 1, 1, 0x91, 0x81, 0xa1, b'x', 1],
        &[0x81, 0xc4, 1, 1, 42, 0xc0],
        &[0x82, 0xc4, 1, 1, 42, 0xc4, 1, 1, 43],
    ];
    for bytes in malformed {
        assert!(try_deintern_map(bytes, &fields).is_err(), "{bytes:?}");
    }
    let row = try_deintern_map(&[0x81, 0xc4, 1, 1, 42], &fields)
        .unwrap()
        .unwrap();
    assert_eq!(row.get("first"), Some(&Value::Int(42)));
    let nested = [0x81, 0xc4, 1, 1, 0x91, 0x81, 0xc4, 1, 2, 42];
    let row = try_deintern_map(&nested, &fields).unwrap().unwrap();
    assert_eq!(row, mpack!({ "first": [ { "second": 42 } ] }));
    assert!(try_deintern_map(&[0x81, 0xc4, 1, 2, 42], &FieldMap::new())
        .unwrap()
        .is_none());
}
