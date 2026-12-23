use crate::read::{FieldId, FieldTarget, IdPath, OrderBy, OrderByItem, OrderDirection};
use crate::wire::codec::tests::derive::typed_error_contract::{self, Expected};
use crate::wire::codec::{wire_decode, wire_encode};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct OrderByItemTwin {
    field: Vec<String>,
    #[serde(default)]
    direction: OrderDirection,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    nulls: Option<crate::read::NullsOrder>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct OrderByTwin {
    items: Vec<OrderByItemTwin>,
}

// Empty OrderBy has one struct member, id 0, containing an empty items vector.
// 3 bytes; recount 1: map/id prefix (2) + empty array (1); recount 2: header + key + array = 3.
const ORDER_EMPTY: &[u8] = &[0x81, 0x00, 0x90];
// Two items: asc(Source([FieldId(1)])), desc(Source([FieldId(2)])); directions are numeric ids.
// 15 bytes; outer map/id/array = 3, each item map + target + direction = 6.
const ORDER_TWO_ITEMS: &[u8] = &[
    0x81, 0x00, 0x92, 0x82, 0x00, 0x91, 0x01, 0x01, 0x00, 0x82, 0x00, 0x91, 0x02, 0x01, 0x01,
];

#[test]
fn order_by_empty_and_two_items_have_exact_numeric_and_named_bytes() {
    let empty = OrderBy { items: vec![] };
    let empty_twin = OrderByTwin { items: vec![] };
    assert_eq!(wire_encode(&empty).unwrap(), ORDER_EMPTY);
    assert_eq!(wire_decode::<OrderBy>(ORDER_EMPTY).unwrap(), empty);
    assert_eq!(rmp_serde::to_vec_named(&empty).unwrap(), ORDER_EMPTY);
    let empty_named = rmp_serde::to_vec_named(&empty_twin).unwrap();
    assert!(rmp_serde::from_slice::<OrderBy>(&empty_named).is_err());

    let two = OrderBy {
        items: vec![
            OrderByItem::asc(FieldTarget::Source(
                IdPath::new(vec![FieldId::new(1).unwrap()]).unwrap(),
            )),
            OrderByItem::desc(FieldTarget::Source(
                IdPath::new(vec![FieldId::new(2).unwrap()]).unwrap(),
            )),
        ],
    };
    let two_twin = OrderByTwin {
        items: vec![
            OrderByItemTwin {
                field: vec!["x".into()],
                direction: OrderDirection::Asc,
                nulls: None,
            },
            OrderByItemTwin {
                field: vec!["y".into()],
                direction: OrderDirection::Desc,
                nulls: None,
            },
        ],
    };
    assert_eq!(wire_encode(&two).unwrap(), ORDER_TWO_ITEMS);
    assert_eq!(wire_decode::<OrderBy>(ORDER_TWO_ITEMS).unwrap(), two);
    assert!(
        wire_decode::<OrderBy>(&[0x81, 0x00, 0x91, 0x81, 0x00, 0x91, 0xa1, b'x', 0x01, 0x00,])
            .is_err()
    );
    assert_eq!(rmp_serde::to_vec_named(&two).unwrap(), ORDER_TWO_ITEMS);
    let two_named = rmp_serde::to_vec_named(&two_twin).unwrap();
    assert!(rmp_serde::from_slice::<OrderBy>(&two_named).is_err());
}

#[test]
fn order_by_rejects_unknown_member_after_valid_items() {
    // Valid `items` id 0 (empty array), followed by unknown id 1; unknown fields are denied.
    // 5 bytes; recount: map header + id 0 + empty array + id 1 + nil.
    let bytes = [0x82, 0x00, 0x90, 0x01, 0xc0];
    let error = wire_decode::<OrderBy>(&bytes).expect_err("unknown OrderBy member decoded");
    assert!(
        typed_error_contract::matches(&error, Expected::Decode),
        "{bytes:02x?}: {error:?}, expected Decode"
    );
}

// Derive anchors: OrderBy's indexed items member is read/clause/order_by.rs:7-12;
// OrderByItem declaration/default rules are read/clause/order_by.rs:36-45;
// FieldPath's Vec<String> shape is read/core/field_path.rs:1-2.
