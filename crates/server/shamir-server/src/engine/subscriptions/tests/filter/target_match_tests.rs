use std::sync::Arc;

use shamir_collections::TMap;
use shamir_db::core::interner::Interner;
use shamir_db::engine::table::InternerReadView;
use shamir_db::types::value::InnerValue;
use shamir_query_types::filter::{Filter, FilterValue};
use shamir_query_types::subscribe::event_mask::EventMask;
use shamir_tx::ChangeOp;

use crate::subscriptions::target_match::{mask_matches, matches_any};

// Build a `(Arc<[u8]>, Arc<InternerReadView>)` tuple from flat key-value
// pairs, suitable for passing as `bytes_decoded` to `matches_any`.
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

fn make_record_bytes(fields: &[(&str, InnerValue)]) -> (Arc<[u8]>, Arc<InternerReadView>) {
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
    let bytes: Arc<[u8]> = Arc::from(inner.to_bytes().expect("serialize").as_ref());
    (
        bytes,
        Arc::new(InternerReadView::from_interner_for_test(interner)),
    )
}

#[test]
fn mask_all_matches_everything() {
    assert!(mask_matches(&EventMask::All, &ChangeOp::Put));
    assert!(mask_matches(&EventMask::All, &ChangeOp::Delete));
}

#[test]
fn mask_put_matches_only_put() {
    assert!(mask_matches(&EventMask::Put, &ChangeOp::Put));
    assert!(!mask_matches(&EventMask::Put, &ChangeOp::Delete));
}

#[test]
fn mask_delete_matches_only_delete() {
    assert!(!mask_matches(&EventMask::Delete, &ChangeOp::Put));
    assert!(mask_matches(&EventMask::Delete, &ChangeOp::Delete));
}

#[test]
fn matches_any_filters_by_repo_table_and_mask() {
    let targets = vec![
        ("repo_a".into(), "users".into(), EventMask::Put, None),
        ("repo_b".into(), "logs".into(), EventMask::All, None),
    ];
    assert!(matches_any(
        &targets,
        "repo_a",
        "users",
        &ChangeOp::Put,
        None
    ));
    assert!(!matches_any(
        &targets,
        "repo_a",
        "users",
        &ChangeOp::Delete,
        None
    ));
    assert!(matches_any(
        &targets,
        "repo_b",
        "logs",
        &ChangeOp::Put,
        None
    ));
    assert!(matches_any(
        &targets,
        "repo_b",
        "logs",
        &ChangeOp::Delete,
        None
    ));
    assert!(!matches_any(
        &targets,
        "repo_a",
        "other",
        &ChangeOp::Put,
        None
    ));
}

#[test]
fn matches_any_rejects_table_collision_across_repos() {
    let targets = vec![("repo_a".into(), "users".into(), EventMask::All, None)];
    assert!(matches_any(
        &targets,
        "repo_a",
        "users",
        &ChangeOp::Put,
        None
    ));
    assert!(!matches_any(
        &targets,
        "repo_b",
        "users",
        &ChangeOp::Put,
        None
    ));
}

#[test]
fn put_with_matching_filter_delivered() {
    let filter = Filter::Eq {
        field: target(&["status"]),
        value: FilterValue::String("active".to_string()),
    };
    let targets = vec![("repo".into(), "users".into(), EventMask::Put, Some(filter))];
    let record = make_record_bytes(&[
        ("status", InnerValue::Str("active".to_string())),
        ("name", InnerValue::Str("alice".to_string())),
    ]);
    assert!(matches_any(
        &targets,
        "repo",
        "users",
        &ChangeOp::Put,
        Some(&record),
    ));
}

#[test]
fn put_with_non_matching_filter_skipped() {
    let filter = Filter::Eq {
        field: target(&["status"]),
        value: FilterValue::String("active".to_string()),
    };
    let targets = vec![("repo".into(), "users".into(), EventMask::Put, Some(filter))];
    let record = make_record_bytes(&[
        ("status", InnerValue::Str("inactive".to_string())),
        ("name", InnerValue::Str("bob".to_string())),
    ]);
    assert!(!matches_any(
        &targets,
        "repo",
        "users",
        &ChangeOp::Put,
        Some(&record),
    ));
}

#[test]
fn delete_with_filter_delivered_regardless() {
    let filter = Filter::Eq {
        field: target(&["status"]),
        value: FilterValue::String("active".to_string()),
    };
    let targets = vec![("repo".into(), "users".into(), EventMask::All, Some(filter))];
    assert!(matches_any(
        &targets,
        "repo",
        "users",
        &ChangeOp::Delete,
        None,
    ));
}

#[test]
fn put_without_filter_delivered() {
    let targets = vec![("repo".into(), "users".into(), EventMask::Put, None)];
    let record = make_record_bytes(&[("status", InnerValue::Str("anything".to_string()))]);
    assert!(matches_any(
        &targets,
        "repo",
        "users",
        &ChangeOp::Put,
        Some(&record),
    ));
}
