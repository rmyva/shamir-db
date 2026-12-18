use bytes::Bytes;
use shamir_query_types::filter::FilterValue;
use shamir_query_types::read::{
    AggregateField, FieldId, FieldTarget, IdPath, OutputSlot, SelectItem,
};
use shamir_storage::error::DbError;
use shamir_types::codecs::interned::query_value_to_inner;
use shamir_types::core::interner::Interner;
use shamir_types::types::common::new_map;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::QueryValue;

use crate::query::filter::FilterContext;
use crate::query::read::aggregate::{apply_aggregate_all_with_context, try_apply_group_by};
use crate::query::read::{GroupBy, Select};

/// Field id for a test field name (ids start at 1).
fn fid(interner: &Interner, name: &str) -> u64 {
    interner.touch_ind(name).unwrap().into_key().id()
}

fn field_agg(name: &str, interner: &Interner) -> AggregateField {
    AggregateField::Field(IdPath::new(vec![FieldId::new(fid(interner, name)).unwrap()]).unwrap())
}

/// `string_agg(value, sep)` — derived label `string_agg_value`.
fn selection(interner: &Interner, separator: &str) -> Select {
    Select {
        items: vec![SelectItem::AggregateFn {
            name: "string_agg".to_string(),
            field: field_agg("value", interner),
            input: None,
            args: vec![FilterValue::String(separator.to_string())],
            alias: OutputSlot(0),
            distinct: false,
        }],
        distinct: false,
    }
}

/// `string_agg(<input>)` over `field: All` — derived label `string_agg`.
fn selection_over(interner: &Interner, input: FilterValue, args: Vec<FilterValue>) -> Select {
    let _ = &interner;
    Select {
        items: vec![SelectItem::AggregateFn {
            name: "string_agg".to_string(),
            field: AggregateField::All,
            input: Some(input),
            args,
            alias: OutputSlot(0),
            distinct: false,
        }],
        distinct: false,
    }
}

fn col_value(interner: &Interner) -> FilterValue {
    FilterValue::FieldRef {
        path: FieldTarget::Source(
            IdPath::new(vec![FieldId::new(fid(interner, "value")).unwrap()]).unwrap(),
        ),
    }
}

fn fixture(interner: &Interner, groups: &[i64]) -> Vec<(RecordId, Bytes)> {
    groups
        .iter()
        .map(|group| {
            let mut row = new_map();
            row.insert("value".into(), QueryValue::Str("é".into()));
            row.insert("group".into(), QueryValue::Int(*group));
            let value = query_value_to_inner(&QueryValue::Map(row), interner).unwrap();
            (RecordId::new(), value.to_bytes().unwrap())
        })
        .collect()
}

#[test]
fn string_agg_rejects_64_kib_separator_at_creation() {
    let interner = Interner::default();
    let refs = new_map();
    let ctx = FilterContext::new(&interner, &refs);
    let error = apply_aggregate_all_with_context(
        &[],
        &selection(&interner, &"s".repeat(64 * 1024)),
        &interner,
        &ctx,
    )
    .unwrap_err();
    assert!(
        matches!(&error, DbError::Validation(message) if message.contains("1024")),
        "{error:?}",
    );
}

#[test]
fn string_agg_default_context_and_byte_boundary() {
    let interner = Interner::default();
    let refs = new_map();
    let records = fixture(&interner, &[0, 0]);
    let select = selection(&interner, "|");
    let ctx = FilterContext::new(&interner, &refs);
    let result = apply_aggregate_all_with_context(&records, &select, &interner, &ctx).unwrap();
    assert_eq!(result[0]["string_agg_value"], "é|é");
    let ctx = ctx.with_max_accumulator_bytes(5);
    let result = apply_aggregate_all_with_context(&records, &select, &interner, &ctx).unwrap();
    assert_eq!(result[0]["string_agg_value"], "é|é");
    let ctx = ctx.with_max_accumulator_bytes(4);
    let error = apply_aggregate_all_with_context(&records, &select, &interner, &ctx).unwrap_err();
    assert!(
        matches!(&error, DbError::Validation(message)
            if message == "result_too_large: ResultBytes actual=5 max=4"),
        "{error:?}",
    );
}

#[test]
fn string_agg_caps_each_group_independently() {
    let interner = Interner::default();
    let refs = new_map();
    let ctx = FilterContext::new(&interner, &refs).with_max_accumulator_bytes(5);
    let select = selection(&interner, "|");
    let group = GroupBy {
        fields: vec![IdPath::new(vec![FieldId::new(fid(&interner, "group")).unwrap()]).unwrap()],
        having: None,
        output_slots: vec![OutputSlot(5)],
    };
    let records = fixture(&interner, &[0, 0, 1, 1]);
    let result = try_apply_group_by(&records, &group, &select, &interner, &ctx).unwrap();
    assert_eq!(result.len(), 2);
    assert_eq!(result[0]["string_agg_value"], "é|é");
    assert_eq!(result[1]["string_agg_value"], "é|é");
    let records = fixture(&interner, &[0, 0, 1, 1, 1]);
    let error = try_apply_group_by(&records, &group, &select, &interner, &ctx).unwrap_err();
    assert!(
        matches!(&error, DbError::Validation(message)
            if message == "result_too_large: ResultBytes actual=8 max=5"),
        "{error:?}",
    );
}

#[test]
fn string_agg_expression_input_obeys_cap() {
    let interner = Interner::default();
    let refs = new_map();
    let records = fixture(&interner, &[0, 0]);
    let select = selection_over(
        &interner,
        col_value(&interner),
        vec![FilterValue::String("|".to_string())],
    );
    let ctx = FilterContext::new(&interner, &refs).with_max_accumulator_bytes(4);
    let error = apply_aggregate_all_with_context(&records, &select, &interner, &ctx).unwrap_err();
    assert!(
        matches!(&error, DbError::Validation(message)
            if message == "result_too_large: ResultBytes actual=5 max=4"),
        "{error:?}",
    );
}

#[test]
fn string_agg_preserves_empty_null_and_type_mismatch_semantics() {
    let interner = Interner::default();
    let refs = new_map();
    let ctx = FilterContext::new(&interner, &refs).with_max_accumulator_bytes(16);
    let records = fixture(&interner, &[0, 0]);
    let select = selection(&interner, "|");
    let empty = apply_aggregate_all_with_context(&[], &select, &interner, &ctx).unwrap();
    assert_eq!(empty[0]["string_agg_value"], "");
    let select = selection_over(&interner, FilterValue::Null, Vec::new());
    let nulls = apply_aggregate_all_with_context(&records, &select, &interner, &ctx).unwrap();
    assert_eq!(nulls[0]["string_agg"], "");
    let select = selection_over(&interner, FilterValue::Int(1), Vec::new());
    let error = apply_aggregate_all_with_context(&records, &select, &interner, &ctx).unwrap_err();
    assert!(
        matches!(&error, DbError::Function(message) if message == "type_mismatch"),
        "{error:?}",
    );
    let select = Select {
        items: vec![SelectItem::AggregateFn {
            name: "string_agg".to_string(),
            field: field_agg("group", &interner),
            input: None,
            args: vec![],
            alias: OutputSlot(0),
            distinct: false,
        }],
        distinct: false,
    };
    let ignored = apply_aggregate_all_with_context(&records, &select, &interner, &ctx).unwrap();
    assert_eq!(ignored[0]["string_agg_group"], "");
}

#[test]
fn string_agg_default_separator_is_capped() {
    let interner = Interner::default();
    let refs = new_map();
    let ctx = FilterContext::new(&interner, &refs).with_max_accumulator_bytes(4);
    let select = Select {
        items: vec![SelectItem::AggregateFn {
            name: "string_agg".to_string(),
            field: field_agg("value", &interner),
            input: None,
            args: vec![],
            alias: OutputSlot(0),
            distinct: false,
        }],
        distinct: false,
    };
    let records = fixture(&interner, &[0, 0]);
    let error = apply_aggregate_all_with_context(&records, &select, &interner, &ctx).unwrap_err();
    assert!(
        matches!(&error, DbError::Validation(message)
            if message == "result_too_large: ResultBytes actual=5 max=4"),
        "{error:?}",
    );
}
