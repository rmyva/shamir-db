use crate::read::{FieldId, FieldTarget, IdPath, OrderByItem, OrderDirection};
use crate::wire::codec::tests::derive::typed_error_contract::{self, Expected};
use crate::wire::codec::{wire_decode, wire_encode};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct OrderByItemTwin {
    field: FieldTarget,
    #[serde(default)]
    direction: OrderDirection,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    nulls: Option<crate::read::NullsOrder>,
}

// Full item: member 0 is Target::Source(IdPath([FieldId(1)])); member 1 is Desc (1),
// member 2 is NullsOrder::Last (1). All enum variants use numeric indexes.
// 8 bytes: map header + member 0 key + one-byte path + direction entry + nulls entry.
const ITEM_FULL: &[u8] = &[0x83, 0x00, 0x91, 0x01, 0x01, 0x01, 0x02, 0x01];
// Default direction remains present; absent Option nulls is omitted from serialization.
// 6 bytes: map header + member 0 key + one-byte path + direction key/value.
const ITEM_DEFAULT: &[u8] = &[0x82, 0x00, 0x91, 0x01, 0x01, 0x01, 0x00];
// Both direction and nulls absent; this frame is rejected because direction is required.
// 4 bytes: map header + member 0 key + one-byte path.
const ITEM_ABSENT: &[u8] = &[0x81, 0x00, 0x91, 0x01, 0x01];
// Missing required direction member 1, then present nulls member 2 with nil.
// 6 bytes: map header + member 0 key + one-byte path + member 2 key + nil.
const ITEM_DIRECTION_HOLE_NULL: &[u8] = &[0x82, 0x00, 0x91, 0x01, 0x01, 0x02, 0xc0];

fn source_field() -> FieldTarget {
    FieldTarget::Source(IdPath::new(vec![FieldId::new(1).unwrap()]).unwrap())
}

fn assert_item(value: OrderByItem, twin: OrderByItemTwin, golden: &[u8]) {
    assert_eq!(wire_encode(&value).unwrap(), golden);
    assert_eq!(wire_decode::<OrderByItem>(golden).unwrap(), value);

    // Both the DTO and its FieldTarget-based twin refuse named serialization.
    assert!(rmp_serde::to_vec_named(&value).is_err());
    assert!(rmp_serde::to_vec_named(&twin).is_err());
}

#[test]
fn order_by_item_full_default_absent_and_index_hole_have_exact_bytes() {
    assert_item(
        OrderByItem {
            field: source_field(),
            direction: OrderDirection::Desc,
            nulls: Some(crate::read::NullsOrder::Last),
        },
        OrderByItemTwin {
            field: source_field(),
            direction: OrderDirection::Desc,
            nulls: Some(crate::read::NullsOrder::Last),
        },
        ITEM_FULL,
    );
    assert_item(
        OrderByItem {
            field: source_field(),
            direction: OrderDirection::Asc,
            nulls: None,
        },
        OrderByItemTwin {
            field: source_field(),
            direction: OrderDirection::Asc,
            nulls: None,
        },
        ITEM_DEFAULT,
    );
    let absent = wire_decode::<OrderByItem>(ITEM_ABSENT);
    assert!(absent.is_err());
    assert!(typed_error_contract::matches(
        &absent.unwrap_err(),
        Expected::Decode
    ));
    let hole = wire_decode::<OrderByItem>(ITEM_DIRECTION_HOLE_NULL);
    assert!(typed_error_contract::matches(
        &hole.unwrap_err(),
        Expected::Decode
    ));
}

fn assert_error(bytes: &[u8], expected: Expected) {
    let error = wire_decode::<OrderByItem>(bytes).expect_err("invalid OrderByItem frame decoded");
    assert!(
        typed_error_contract::matches(&error, expected),
        "{bytes:02x?}: {error:?}, expected {expected:?}"
    );
}

#[test]
fn order_by_item_rejects_unknown_member_and_wrong_member_type() {
    // Member ids 0, 1, 2 are field, direction, nulls; unknown id 3 is rejected.
    assert_error(&[0x82, 0x00, 0x90, 0x03, 0xc0], Expected::Decode);
    // Wrong field member type: nil cannot decode as a FieldTarget.
    assert_error(&[0x82, 0x00, 0xc0, 0x01, 0xc0], Expected::Decode);
    // A string segment (the named FieldPath form) cannot decode as a numeric source path.
    // 6 bytes: map header + member 0 key + string + member 1 key + nil.
    assert_error(&[0x82, 0x00, 0xa1, b'x', 0x01, 0xc0], Expected::Decode);
    // A signed field id is rejected in place of the unsigned numeric FieldId.
    assert_error(
        &[0x82, 0x00, 0x91, 0xff, 0x01, 0x01, 0x00],
        Expected::Decode,
    );
    // Unknown numeric direction and nulls discriminants are rejected.
    assert_error(
        &[0x82, 0x00, 0x91, 0x01, 0x01, 0x01, 0x02],
        Expected::Decode,
    );
    assert_error(
        &[0x83, 0x00, 0x91, 0x01, 0x01, 0x01, 0x00, 0x02, 0x02],
        Expected::Decode,
    );
    // Duplicate member 0 is rejected.
    assert_error(
        &[0x83, 0x00, 0x91, 0x01, 0x00, 0x91, 0x01, 0x01, 0x00],
        Expected::Decode,
    );
    // Trailing bytes after an otherwise valid item are rejected.
    assert_error(
        &[0x82, 0x00, 0x91, 0x01, 0x01, 0x01, 0x00, 0xc0],
        Expected::Decode,
    );
}

// Derive anchors: declarations/defaults/skip are read/clause/order_by.rs:36-45;
// Target/IdPath serialization is read/core/field_path.rs:59-70, 115-138. Indexed struct keys
// advance through skipped fields (including holes) at wire/codec/indexed_keys.rs:87-102.
