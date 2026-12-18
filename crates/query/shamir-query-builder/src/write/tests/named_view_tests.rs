//! Named in-process row view tests (FKD1 lane 1, extension 5): id-keyed
//! `Full` rows and slot-keyed `Projection` rows become name-keyed maps
//! through the reverse dictionary; unknown IDs are typed refusals.

use shamir_collections::{new_map, TMap};
use shamir_query_types::read::{FieldId, OutputSlot, QueryRecord};
use shamir_query_types::write::DVal;
use shamir_types::types::value::QueryValue;

use crate::write::dict::named_view::{named_row, named_scalar_row, SlotLabels};
use crate::write::field_dictionary::{DictError, LocalFieldDictionary};

fn fid(value: u64) -> FieldId {
    FieldId::new(value).unwrap()
}

fn dict() -> LocalFieldDictionary {
    LocalFieldDictionary::from_pairs([("a", fid(1)), ("b", fid(300)), ("c", fid(2))]).unwrap()
}

fn labels(entries: impl IntoIterator<Item = (u64, &'static str)>) -> SlotLabels {
    let mut labels: SlotLabels = new_map();
    for (slot, label) in entries {
        labels.insert(OutputSlot(slot), label.to_owned());
    }
    labels
}

#[test]
fn full_map_row_becomes_name_keyed() {
    let names = dict().reverse();
    let mut row: TMap<FieldId, DVal> = new_map();
    row.insert(fid(1), DVal::Int(7));
    row.insert(fid(300), DVal::String("x".to_owned()));
    let record = QueryRecord::Full(DVal::Map(row), None);
    let named = named_row(&record, &names, &labels([])).unwrap();
    assert_eq!(named.get("a"), Some(&QueryValue::Int(7)));
    assert_eq!(named.get("b"), Some(&QueryValue::Str("x".to_owned())));
    assert_eq!(named.get("c"), None);
}

#[test]
fn full_row_nested_maps_and_unknown_ids() {
    let names = dict().reverse();
    let mut nested: TMap<FieldId, DVal> = new_map();
    nested.insert(fid(2), DVal::Bool(true));
    let mut row: TMap<FieldId, DVal> = new_map();
    row.insert(fid(1), DVal::Array(vec![DVal::Map(nested)]));
    let record = QueryRecord::Full(DVal::Map(row), None);
    let named = named_row(&record, &names, &labels([])).unwrap();
    assert_eq!(
        named.get("a"),
        Some(&QueryValue::List(vec![QueryValue::Map(
            [("c".to_owned(), QueryValue::Bool(true))]
                .into_iter()
                .collect()
        )]))
    );

    let mut unknown: TMap<FieldId, DVal> = new_map();
    unknown.insert(fid(9), DVal::Int(1));
    let err = named_row(
        &QueryRecord::Full(DVal::Map(unknown), None),
        &names,
        &labels([]),
    )
    .unwrap_err();
    assert_eq!(err, DictError::UnknownFieldId(9));
}

#[test]
fn projection_row_uses_supplied_labels() {
    let names = dict().reverse();
    let mut slots: TMap<OutputSlot, DVal> = new_map();
    slots.insert(OutputSlot(0), DVal::Int(1));
    slots.insert(OutputSlot(1), DVal::Uint(i64::MAX as u64 + 1));
    let record = QueryRecord::Projection(slots, None);
    let named = named_row(&record, &names, &labels([(0, "total"), (1, "big")])).unwrap();
    assert_eq!(named.get("total"), Some(&QueryValue::Int(1)));
    assert_eq!(
        named.get("big"),
        Some(&QueryValue::Big((i64::MAX as u64 + 1).into()))
    );
    let err = named_row(&record, &names, &labels([(0, "total")])).unwrap_err();
    assert_eq!(err, DictError::UnknownOutputSlot(1));
}

#[test]
fn non_map_rows_are_typed_refusals_or_scalars() {
    let names = dict().reverse();
    let scalar = QueryRecord::Full(DVal::Int(3), None);
    assert!(named_row(&scalar, &names, &labels([])).is_err());
    assert_eq!(named_scalar_row(&scalar, &names), Ok(QueryValue::Int(3)));
    let bytes = QueryRecord::IdBytes(vec![1, 2, 3].into());
    assert!(named_scalar_row(&bytes, &names).is_err());
    assert_eq!(
        named_row(&bytes, &names, &labels([])),
        Err(DictError::NotNamedValue("IdBytes"))
    );
    let executable = QueryRecord::Full(DVal::Map(new_map()), None);
    let named = named_row(&executable, &names, &labels([])).unwrap();
    assert!(named.is_empty());
}
