//! apply_group_by / aggregate-all execution tests — numeric DTOs.

use shamir_funclib::scalar_resolver::ScalarResolver;
use shamir_query_types::filter::{Filter, FilterValue, ValueCompareOp};
use shamir_query_types::read::{AggFunc, FieldTarget, OutputSlot};

use super::helpers::{
    field_path, make_record, make_records, sel_agg, sel_count_all, sel_field, to_bytes_records,
};
use crate::query::filter::eval_context::FilterContext;
use crate::query::read::*;
use shamir_types::core::interner::Interner;
use shamir_types::types::common::new_map;
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::InnerValue;

/// HAVING `sum(age) > n` on the numeric grammar: a value-vs-value compare
/// against the visible output slot of the sum item (row 6 — no runtime
/// string search for labels).
fn having_sum_gt(sum_slot: u64, n: i64) -> Filter {
    Filter::ValueCompare {
        left: FilterValue::FieldRef {
            path: FieldTarget::Output(OutputSlot(sum_slot)),
        },
        cmp: ValueCompareOp::Gt,
        right: FilterValue::Int(n),
    }
}

#[test]
fn group_by_count() {
    let interner = Interner::default();
    let city = field_path(&interner, &["city"]).segments()[0].get();
    let records = make_records(&interner);
    let refs = new_map();
    let ctx = FilterContext::new(&interner, &refs);

    let group_by = GroupBy {
        fields: vec![field_path(&interner, &["city"])],
        having: None,
        output_slots: vec![OutputSlot(0)],
    };
    let select = Select {
        items: vec![sel_field(city, 0), sel_count_all(1)],
        distinct: false,
    };

    let result = apply_group_by(
        &to_bytes_records(&records),
        &group_by,
        &select,
        &interner,
        &ctx,
    )
    .expect("aggregate execution succeeds");
    assert_eq!(result.len(), 2);
    assert_eq!(result[0]["city"], "LA");
    assert_eq!(result[0]["count"], 2_i64);
    assert_eq!(result[1]["city"], "NYC");
    assert_eq!(result[1]["count"], 2_i64);
}

#[test]
fn group_by_sum_avg() {
    let interner = Interner::default();
    let city = field_path(&interner, &["city"]).segments()[0].get();
    let age = field_path(&interner, &["age"]).segments()[0].get();
    let records = make_records(&interner);
    let refs = new_map();
    let ctx = FilterContext::new(&interner, &refs);

    let group_by = GroupBy {
        fields: vec![field_path(&interner, &["city"])],
        having: None,
        output_slots: vec![OutputSlot(0)],
    };
    let select = Select {
        items: vec![
            sel_field(city, 0),
            sel_agg(AggFunc::Sum, age, 1),
            sel_agg(AggFunc::Avg, age, 2),
        ],
        distinct: false,
    };

    let result = apply_group_by(
        &to_bytes_records(&records),
        &group_by,
        &select,
        &interner,
        &ctx,
    )
    .expect("aggregate execution succeeds");
    assert_eq!(result[0]["city"], "LA");
    assert_eq!(result[0]["sum_age"], 50_i64);
    assert_eq!(result[0]["avg_age"], 25.0_f64);
    assert_eq!(result[1]["city"], "NYC");
    assert_eq!(result[1]["sum_age"], 65_i64);
    assert_eq!(result[1]["avg_age"], 32.5_f64);
}

#[test]
fn group_by_min_max() {
    let interner = Interner::default();
    let city = field_path(&interner, &["city"]).segments()[0].get();
    let age = field_path(&interner, &["age"]).segments()[0].get();
    let records = make_records(&interner);
    let refs = new_map();
    let ctx = FilterContext::new(&interner, &refs);

    let group_by = GroupBy {
        fields: vec![field_path(&interner, &["city"])],
        having: None,
        output_slots: vec![OutputSlot(0)],
    };
    let select = Select {
        items: vec![
            sel_field(city, 0),
            sel_agg(AggFunc::Min, age, 1),
            sel_agg(AggFunc::Max, age, 2),
        ],
        distinct: false,
    };

    let result = apply_group_by(
        &to_bytes_records(&records),
        &group_by,
        &select,
        &interner,
        &ctx,
    )
    .expect("aggregate execution succeeds");
    assert_eq!(result[0]["min_age"], 25_i64);
    assert_eq!(result[0]["max_age"], 25_i64);
    assert_eq!(result[1]["min_age"], 30_i64);
    assert_eq!(result[1]["max_age"], 35_i64);
}

#[test]
fn group_by_having() {
    let interner = Interner::default();
    let city = field_path(&interner, &["city"]).segments()[0].get();
    let age = field_path(&interner, &["age"]).segments()[0].get();
    let records = make_records(&interner);
    let refs = new_map();
    let ctx = FilterContext::new(&interner, &refs);

    let group_by = GroupBy {
        fields: vec![field_path(&interner, &["city"])],
        // Group key slot 0 (aligned with `fields`).
        output_slots: vec![OutputSlot(0)],
        having: Some(having_sum_gt(1, 55)),
    };
    let select = Select {
        items: vec![sel_field(city, 0), sel_agg(AggFunc::Sum, age, 1)],
        distinct: false,
    };

    let result = apply_group_by(
        &to_bytes_records(&records),
        &group_by,
        &select,
        &interner,
        &ctx,
    )
    .expect("aggregate execution succeeds");
    assert_eq!(result.len(), 1);
    assert_eq!(result[0]["city"], "NYC");
}

#[test]
fn group_by_multiple_fields() {
    let interner = Interner::default();
    let city = field_path(&interner, &["city"]).segments()[0].get();
    let age = field_path(&interner, &["age"]).segments()[0].get();
    let records = vec![
        (RecordId::new(), make_record(&interner, "Alice", 25, "NYC")),
        (RecordId::new(), make_record(&interner, "Bob", 25, "NYC")),
        (RecordId::new(), make_record(&interner, "Carol", 30, "NYC")),
    ];
    let refs = new_map();
    let ctx = FilterContext::new(&interner, &refs);

    let group_by = GroupBy {
        fields: vec![
            field_path(&interner, &["city"]),
            field_path(&interner, &["age"]),
        ],
        output_slots: vec![OutputSlot(0), OutputSlot(1)],
        having: None,
    };
    let select = Select {
        items: vec![sel_field(city, 0), sel_field(age, 1), sel_count_all(2)],
        distinct: false,
    };

    let result = apply_group_by(
        &to_bytes_records(&records),
        &group_by,
        &select,
        &interner,
        &ctx,
    )
    .expect("aggregate execution succeeds");
    assert_eq!(result.len(), 2);
}

#[test]
fn group_by_empty_input() {
    let interner = Interner::default();
    let city = field_path(&interner, &["city"]).segments()[0].get();
    let records: Vec<(RecordId, InnerValue)> = vec![];
    let refs = new_map();
    let ctx = FilterContext::new(&interner, &refs);

    let group_by = GroupBy {
        fields: vec![field_path(&interner, &["city"])],
        having: None,
        output_slots: vec![OutputSlot(0)],
    };
    // Slot 0 is the group key; the aggregate takes its own slot (1).
    let select = Select {
        items: vec![sel_field(city, 0), sel_count_all(1)],
        distinct: false,
    };

    let result = apply_group_by(
        &to_bytes_records(&records),
        &group_by,
        &select,
        &interner,
        &ctx,
    )
    .expect("aggregate execution succeeds");
    assert!(result.is_empty());
}

// ============================================================================
// apply_aggregate_all tests
// ============================================================================

#[test]
fn aggregate_all_count_sum() {
    let interner = Interner::default();
    let age = field_path(&interner, &["age"]).segments()[0].get();
    let records = make_records(&interner);

    let select = Select {
        items: vec![sel_count_all(0), sel_agg(AggFunc::Sum, age, 1)],
        distinct: false,
    };

    let result = apply_aggregate_all(
        &to_bytes_records(&records),
        &select,
        &interner,
        ScalarResolver::builtins_only(),
    )
    .expect("aggregate execution succeeds");
    assert_eq!(result.len(), 1);
    assert_eq!(result[0]["count"], 4_i64);
    assert_eq!(result[0]["sum_age"], 115_i64);
}
