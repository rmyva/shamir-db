//! ORDER BY stored-key sort through `TopKHeap::push_stored`: the stored row's
//! key decides the top-K even when the projected value hides the field.

use shamir_types::core::interner::Interner;
use shamir_types::types::common::new_map;
use shamir_types::types::value::{InnerValue, QueryValue};

use super::select_order_page::helpers::{empty_slot_keys, order_asc};
use crate::query::read::order::{stored_order_keys, TopKHeap};

/// Regression: `push_stored` takes each row's sort key out of the supplied
/// stored row, so a `name` absent from the projected `Int(id)` still orders
/// (and bounds) the top-K.
#[test]
fn stored_keys_order_hidden_field() {
    let interner = Interner::new();
    let key = interner.touch_ind("name").unwrap().into_key();
    let order = order_asc(&interner, "name");
    let rows = [(1, "b"), (2, "a"), (3, "c")];
    let slot_keys = empty_slot_keys();
    let mut heap = TopKHeap::new(&order, &interner, &slot_keys, 0, 2, false);
    for &(id, name) in &rows {
        let mut map = new_map();
        map.insert(key.clone(), InnerValue::Str(name.into()));
        let keys = stored_order_keys(&InnerValue::Map(map), &order.items);
        heap.push_stored(QueryValue::Int(id), None, Some(keys));
    }
    let ids: Vec<i64> = heap
        .into_sorted()
        .0
        .into_iter()
        .map(|v| match v {
            QueryValue::Int(i) => i,
            other => panic!("unexpected value {other:?}"),
        })
        .collect();
    assert_eq!(ids, [2, 1]);
}
