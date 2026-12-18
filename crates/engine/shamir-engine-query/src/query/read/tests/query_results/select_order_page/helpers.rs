//! Shared helpers for the select/order/page test modules (moved verbatim
//! from the former `exec_tests.rs`).

use bytes::Bytes;
use shamir_query_types::filter::FilterValue;
use shamir_query_types::read::{
    AggFunc, AggregateField, FieldId, FieldTarget, IdPath, OrderBy, OutputSlot, SelectItem,
};
use shamir_types::core::interner::{Interner, InternerKey, TouchInd};
use shamir_types::types::common::new_map;
use shamir_types::types::common::TMap;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;

/// Numeric source path spelled through the test interner.
pub(in crate::query::read::tests) fn field_path(interner: &Interner, names: &[&str]) -> IdPath {
    IdPath::new(
        names
            .iter()
            .map(|n| FieldId::new(intern(interner, n)).unwrap())
            .collect(),
    )
    .unwrap()
}

/// Numeric ORDER BY item (ascending) over one field.
pub(in crate::query::read::tests) fn order_item_asc(
    interner: &Interner,
    name: &str,
) -> shamir_query_types::read::OrderByItem {
    shamir_query_types::read::OrderByItem::asc(order_field(interner, &[name]))
}

/// Numeric source-path ORDER BY target spelled through the test interner.
pub(in crate::query::read::tests) fn order_field(
    interner: &Interner,
    names: &[&str],
) -> FieldTarget {
    FieldTarget::Source(
        IdPath::new(
            names
                .iter()
                .map(|n| FieldId::new(intern(interner, n)).unwrap())
                .collect(),
        )
        .unwrap(),
    )
}

/// ORDER BY one field ascending.
pub(in crate::query::read::tests) fn order_asc(interner: &Interner, name: &str) -> OrderBy {
    OrderBy::asc(order_field(interner, &[name]))
}

/// ORDER BY one field descending.
pub(in crate::query::read::tests) fn order_desc(interner: &Interner, name: &str) -> OrderBy {
    OrderBy::desc(order_field(interner, &[name]))
}

/// Empty derived output-label map (no visible output slots).
pub(in crate::query::read::tests) fn empty_slot_keys() -> TMap<u64, String> {
    new_map()
}

/// S4 helper: encode `InnerValue` records to `Bytes` for the lens-fed
/// aggregate pipeline.
pub(in crate::query::read::tests) fn to_bytes_records(
    records: &[(RecordId, InnerValue)],
) -> Vec<(RecordId, Bytes)> {
    records
        .iter()
        .map(|(id, iv)| {
            let bytes = iv.to_bytes().expect("encode InnerValue to bytes");
            (*id, bytes)
        })
        .collect()
}

/// Helper: intern a string and return its u64 id.
pub(in crate::query::read::tests) fn intern(interner: &Interner, s: &str) -> u64 {
    match interner.touch_ind(s) {
        Ok(TouchInd::New(k)) | Ok(TouchInd::Exists(k)) => k.id(),
        Err(e) => panic!("intern failed: {}", e),
    }
}

/// Build a simple record: `{ "name": Str, "age": Int, "city": Str }`.
pub(in crate::query::read::tests) fn make_record(
    interner: &Interner,
    name: &str,
    age: i64,
    city: &str,
) -> InnerValue {
    let mut map = new_map();
    map.insert(
        InternerKey::new(intern(interner, "name")),
        InnerValue::Str(name.into()),
    );
    map.insert(
        InternerKey::new(intern(interner, "age")),
        InnerValue::Int(age),
    );
    map.insert(
        InternerKey::new(intern(interner, "city")),
        InnerValue::Str(city.into()),
    );
    InnerValue::Map(map)
}

pub(in crate::query::read::tests) fn make_records(
    interner: &Interner,
) -> Vec<(RecordId, InnerValue)> {
    vec![
        (RecordId::new(), make_record(interner, "Alice", 30, "NYC")),
        (RecordId::new(), make_record(interner, "Bob", 25, "LA")),
        (RecordId::new(), make_record(interner, "Carol", 35, "NYC")),
        (RecordId::new(), make_record(interner, "Dave", 25, "LA")),
    ]
}

// ── numeric select-item constructors (label = the derived default) ──────

fn source(path_id: u64) -> FieldTarget {
    FieldTarget::Source(IdPath::new(vec![FieldId::new(path_id).unwrap()]).unwrap())
}

/// Field select item (derived label = the field's spelling).
pub(crate) fn sel_field(path_id: u64, slot: u64) -> SelectItem {
    SelectItem::Field {
        path: source(path_id),
        alias: OutputSlot(slot),
    }
}

/// Fast-path aggregate over a field (derived label e.g. `sum_age`).
pub(crate) fn sel_agg(func: AggFunc, path_id: u64, slot: u64) -> SelectItem {
    SelectItem::Aggregate {
        func,
        field: AggregateField::Field(IdPath::new(vec![FieldId::new(path_id).unwrap()]).unwrap()),
        input: None,
        alias: OutputSlot(slot),
        distinct: false,
    }
}

/// COUNT(*) (derived label `count`).
pub(crate) fn sel_count_all(slot: u64) -> SelectItem {
    SelectItem::CountAll {
        alias: OutputSlot(slot),
    }
}

/// Library aggregate over a field (derived label e.g. `median_age`).
pub(crate) fn sel_agg_fn(name: &str, path_id: u64, slot: u64) -> SelectItem {
    SelectItem::AggregateFn {
        name: name.to_string(),
        field: AggregateField::Field(IdPath::new(vec![FieldId::new(path_id).unwrap()]).unwrap()),
        input: None,
        args: Vec::new(),
        alias: OutputSlot(slot),
        distinct: false,
    }
}

/// Library aggregate with constant arguments.
pub(crate) fn sel_agg_fn_with_args(
    name: &str,
    path_id: u64,
    args: Vec<FilterValue>,
    slot: u64,
) -> SelectItem {
    SelectItem::AggregateFn {
        name: name.to_string(),
        field: AggregateField::Field(IdPath::new(vec![FieldId::new(path_id).unwrap()]).unwrap()),
        input: None,
        args,
        alias: OutputSlot(slot),
        distinct: false,
    }
}
