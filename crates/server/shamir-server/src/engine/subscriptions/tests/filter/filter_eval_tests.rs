use std::sync::Arc;

use shamir_collections::TMap;
use shamir_db::core::interner::Interner;
use shamir_db::engine::table::InternerReadView;
use shamir_db::types::value::InnerValue;
use shamir_query_types::filter::{Filter, FilterValue};

use crate::subscriptions::filter_eval::{filter_matches_bytes, filter_matches_inner};

// Build an `InnerValue::Map` from flat key-value pairs, serialize it to
// bytes, and return `(bytes, InnerValue, Arc<InternerReadView>)`.

// Deterministic test-local field-id space: within one test (one thread) the
// same name always maps to the same numeric id, shared by the filter
// targets and the record keys.
thread_local! {
    static FIELD_IDS: std::cell::RefCell<shamir_collections::TMap<String, u64>> =
        std::cell::RefCell::new(shamir_collections::TMap::default());
}

fn field_id(name: &str) -> u64 {
    FIELD_IDS.with(|ids| {
        let mut ids = ids.borrow_mut();
        if let Some(id) = ids.get(name) {
            return *id;
        }
        let id = ids.len() as u64 + 1;
        ids.insert(name.to_string(), id);
        id
    })
}

/// Build a `FieldTarget::Source` id path from textual test names.
fn target(path: &[&str]) -> shamir_query_types::read::FieldTarget {
    let segments = path
        .iter()
        .map(|name| shamir_query_types::read::FieldId::new(field_id(name)).expect("nonzero id"))
        .collect();
    shamir_query_types::read::FieldTarget::Source(
        shamir_query_types::read::IdPath::new(segments).expect("nonempty path"),
    )
}

/// A record interner whose ids mirror the test-local field-id space: names
/// are touched in ascending field-id order.
fn record_interner(names_in_id_order: &[&str]) -> Interner {
    let interner = Interner::new();
    for name in names_in_id_order {
        interner.touch_ind(name).expect("intern field");
    }
    interner
}

fn make_record(fields: &[(&str, InnerValue)]) -> (Vec<u8>, InnerValue, Arc<InternerReadView>) {
    let mut order: Vec<(u64, &str)> = fields.iter().map(|(f, _)| (field_id(f), *f)).collect();
    order.sort_by_key(|(id, _)| *id);
    let names: Vec<&str> = order.iter().map(|(_, n)| *n).collect();
    let interner = record_interner(&names);
    let mut map: TMap<_, InnerValue> = TMap::default();
    for (field, val) in fields {
        let key = shamir_db::core::interner::InternerKey::new(field_id(field));
        map.insert(key, val.clone());
    }
    let inner = InnerValue::Map(map);
    let bytes = Vec::from(inner.to_bytes().expect("serialize").as_ref());
    let cell = Arc::new(InternerReadView::from_interner_for_test(interner));
    (bytes, inner, cell)
}

#[test]
fn filter_matches_bytes_eq() {
    let filter = Filter::Eq {
        field: target(&["name"]),
        value: FilterValue::String("alice".to_string()),
    };
    let (yes_bytes, _, cell) = make_record(&[("name", InnerValue::Str("alice".to_string()))]);
    let (no_bytes, _, cell_no) = make_record(&[("name", InnerValue::Str("bob".to_string()))]);
    assert!(filter_matches_bytes(&filter, &yes_bytes, &cell));
    assert!(!filter_matches_bytes(&filter, &no_bytes, &cell_no));
}

#[test]
fn filter_matches_bytes_and() {
    let filter = Filter::And {
        filters: vec![
            Filter::Eq {
                field: target(&["status"]),
                value: FilterValue::String("active".to_string()),
            },
            Filter::Gt {
                field: target(&["age"]),
                value: FilterValue::Int(18),
            },
        ],
    };
    let (yes_bytes, _, cell_yes) = make_record(&[
        ("status", InnerValue::Str("active".to_string())),
        ("age", InnerValue::Int(25)),
    ]);
    let (no_bytes, _, cell_no) = make_record(&[
        ("status", InnerValue::Str("active".to_string())),
        ("age", InnerValue::Int(15)),
    ]);
    assert!(filter_matches_bytes(&filter, &yes_bytes, &cell_yes));
    assert!(!filter_matches_bytes(&filter, &no_bytes, &cell_no));
}

#[test]
fn filter_matches_bytes_nested_field() {
    let filter = Filter::Eq {
        field: target(&["address", "city"]),
        value: FilterValue::String("Jerusalem".to_string()),
    };

    // Nested record keyed through the SAME test-local field-id space as the
    // filter target (`target` runs first, pinning address/city ids).
    let build = |city: &str| {
        let interner = record_interner(&["address", "city"]);
        let mut city_map: TMap<_, InnerValue> = TMap::default();
        city_map.insert(
            shamir_db::core::interner::InternerKey::new(field_id("city")),
            InnerValue::Str(city.to_string()),
        );
        let mut root_map: TMap<_, InnerValue> = TMap::default();
        root_map.insert(
            shamir_db::core::interner::InternerKey::new(field_id("address")),
            InnerValue::Map(city_map),
        );
        let inner = InnerValue::Map(root_map);
        let bytes = Vec::from(inner.to_bytes().expect("serialize").as_ref());
        let cell = Arc::new(InternerReadView::from_interner_for_test(interner));
        (bytes, inner, cell)
    };
    let (yes_bytes, _, cell_yes) = build("Jerusalem");
    let (no_bytes, _, cell_no) = build("Tel Aviv");

    assert!(filter_matches_bytes(&filter, &yes_bytes, &cell_yes));
    assert!(!filter_matches_bytes(&filter, &no_bytes, &cell_no));
}

// --- Backward-compat tests for filter_matches_inner ---

#[test]
fn filter_matches_inner_eq() {
    let filter = Filter::Eq {
        field: target(&["name"]),
        value: FilterValue::String("alice".to_string()),
    };
    let (_, yes, cell) = make_record(&[("name", InnerValue::Str("alice".to_string()))]);
    let (_, no, cell_no) = make_record(&[("name", InnerValue::Str("bob".to_string()))]);
    assert!(filter_matches_inner(&filter, &yes, &cell));
    assert!(!filter_matches_inner(&filter, &no, &cell_no));
}

#[test]
fn filter_matches_inner_and() {
    let filter = Filter::And {
        filters: vec![
            Filter::Eq {
                field: target(&["status"]),
                value: FilterValue::String("active".to_string()),
            },
            Filter::Gt {
                field: target(&["age"]),
                value: FilterValue::Int(18),
            },
        ],
    };
    let (_, yes, cell_yes) = make_record(&[
        ("status", InnerValue::Str("active".to_string())),
        ("age", InnerValue::Int(25)),
    ]);
    let (_, no, cell_no) = make_record(&[
        ("status", InnerValue::Str("active".to_string())),
        ("age", InnerValue::Int(15)),
    ]);
    assert!(filter_matches_inner(&filter, &yes, &cell_yes));
    assert!(!filter_matches_inner(&filter, &no, &cell_no));
}
