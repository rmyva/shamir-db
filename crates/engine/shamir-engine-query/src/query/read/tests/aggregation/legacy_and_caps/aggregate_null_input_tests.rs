//! Builder output must retain literal NULL when decoded before execution.

use bytes::Bytes;
use shamir_query_types::read::GroupBy;
use shamir_types::codecs::interned::query_value_to_inner;
use shamir_types::core::interner::Interner;
use shamir_types::types::common::new_map_wc;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::QueryValue;

use crate::query::filter::FilterContext;
use crate::query::read::aggregate::{apply_aggregate_all_with_context, try_apply_group_by};
use shamir_query_types::filter::FilterValue;
use shamir_query_types::read::{
    AggFunc, AggregateField, FieldId, IdPath, OutputSlot, Select, SelectItem,
};
use shamir_query_types::wire::codec::{wire_decode, wire_encode};

fn records(interner: &Interner) -> Vec<(RecordId, Bytes)> {
    [1, 1, 2]
        .into_iter()
        .map(|group| {
            let mut record = new_map_wc(2);
            record.insert("group".to_string(), QueryValue::Int(group));
            record.insert("v".to_string(), QueryValue::Int(7));
            let inner = query_value_to_inner(&QueryValue::Map(record), interner).unwrap();
            (RecordId::new(), inner.to_bytes().unwrap())
        })
        .collect()
}

/// Aggregate over a literal/expression input (field `All` → the derived
/// label is the bare function name).
fn agg_over(func: AggFunc, input: FilterValue, slot: u64) -> SelectItem {
    SelectItem::Aggregate {
        func,
        field: AggregateField::All,
        input: Some(input),
        alias: OutputSlot(slot),
        distinct: false,
    }
}

/// Field id for a test field name (ids start at 1).
fn fid(interner: &Interner, name: &str) -> u64 {
    interner.touch_ind(name).unwrap().into_key().id()
}

/// Aggregate over a field (derived label `<func>_<spelling>`).
fn agg_field(func: AggFunc, interner: &Interner, name: &str, slot: u64) -> SelectItem {
    SelectItem::Aggregate {
        func,
        field: AggregateField::Field(
            IdPath::new(vec![FieldId::new(fid(interner, name)).unwrap()]).unwrap(),
        ),
        input: None,
        alias: OutputSlot(slot),
        distinct: false,
    }
}

fn selection(interner: &Interner) -> Select {
    // Numeric successor of the builder selection: literal-NULL inputs keep
    // their present-null semantics (never decoded into a missing input), and
    // every label is the derived default (no invented alias strings).
    Select {
        items: vec![
            agg_over(AggFunc::Count, FilterValue::Null, 0), // count
            agg_field(AggFunc::Count, interner, "group", 1), // count_group
            agg_over(AggFunc::Sum, FilterValue::Null, 2),   // sum
            agg_over(AggFunc::Avg, FilterValue::Null, 3),   // avg
            agg_over(AggFunc::Min, FilterValue::Null, 4),   // min
            agg_over(AggFunc::Max, FilterValue::Null, 5),   // max
            SelectItem::AggregateFn {
                name: "median".into(),
                field: AggregateField::All,
                input: Some(FilterValue::Null),
                args: vec![],
                alias: OutputSlot(6),
                distinct: false,
            }, // median
            agg_field(AggFunc::Count, interner, "v", 7),    // count_v
            agg_field(AggFunc::Sum, interner, "v", 8),      // sum_v
        ],
        distinct: false,
    }
}

fn assert_aggregates(result: &QueryValue, count: i64) {
    assert_eq!(result.get("count"), Some(&QueryValue::Int(0)));
    assert_eq!(result.get("count_group"), Some(&QueryValue::Int(count)));
    assert_eq!(result.get("count_v"), Some(&QueryValue::Int(count)));
    assert_eq!(result.get("sum_v"), Some(&QueryValue::Int(7 * count)));
    for name in ["sum", "avg", "min", "max", "median"] {
        assert_eq!(result.get(name), Some(&QueryValue::Null), "{name}");
    }
}

/// Red before the fix: wire decoding turns COUNT(NULL) into COUNT(All)=3;
/// even without wire loss the old SUM accumulator's empty identity is 0.
#[test]
fn ungrouped_literal_null_survives_builder_wire_and_execution() {
    let interner = Interner::default();
    let refs = new_map_wc(0);
    let ctx = FilterContext::new(&interner, &refs);
    let built = selection(&interner);
    let wire = wire_encode(&built).unwrap();
    let decoded: Select = wire_decode(&wire).unwrap();
    let records = records(&interner);
    for select in [&decoded, &built] {
        let result = apply_aggregate_all_with_context(&records, select, &interner, &ctx).unwrap();
        assert_eq!(result.len(), 1);
        assert_aggregates(&result[0], 3);
    }
}

/// Red before the fix: each group's COUNT(NULL) counts its rows after decode,
/// and SUM(NULL) returns 0 instead of NULL.
#[test]
fn grouped_literal_null_survives_builder_wire_and_execution() {
    let interner = Interner::default();
    let refs = new_map_wc(0);
    let ctx = FilterContext::new(&interner, &refs);
    let built = selection(&interner);
    let wire = wire_encode(&built).unwrap();
    let decoded: Select = wire_decode(&wire).unwrap();
    let records = records(&interner);
    for select in [&decoded, &built] {
        let result = try_apply_group_by(
            &records,
            &GroupBy {
                fields: vec![
                    IdPath::new(vec![FieldId::new(fid(&interner, "group")).unwrap()]).unwrap(),
                ],
                having: None,
                output_slots: vec![OutputSlot(9)],
            },
            select,
            &interner,
            &ctx,
        )
        .unwrap();
        assert_eq!(result.len(), 2);
        for (group, count) in [(1, 2), (2, 1)] {
            let row = result
                .iter()
                .find(|row| row.get("group") == Some(&QueryValue::Int(group)))
                .unwrap();
            assert_aggregates(row, count);
        }
    }
}
