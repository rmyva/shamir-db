//! A `$query` result is named by the dictionary of the repository that
//! produced it, per referenced operation.

use std::collections::BTreeMap;
use std::sync::Arc;

use crate::query::filter::eval::resolve_filter_query;
use crate::query::filter::eval_context::FilterContext;
use crate::query::filter::{FilterValue, Producers, ResultNames};
use crate::query::read::aggregate::apply_aggregate_all_with_context;
use crate::query::read::select_projection::SelectProjection;
use crate::query::read::{QueryRecord, QueryResult, Select, SelectItem};
use shamir_funclib::scalar_resolver::ScalarResolver;
use shamir_query_types::read::query_result::QueryResultValue;
use shamir_query_types::read::{AggFunc, AggregateField, NavStep, OpSlot, OutputSlot};
use shamir_query_types::write::DVal;
use shamir_types::core::interner::Interner;
use shamir_types::mpack;
use shamir_types::types::common::{new_map, TMap};
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::{InnerValue, QueryValue};
use tokio::sync::OnceCell;

use crate::query::filter::tests::eval_tests::shared::helpers::fid;

fn named_by(interner: Interner) -> ResultNames {
    ResultNames::new(
        Some(Arc::new(OnceCell::new_with(Some(interner)))),
        Producers::default(),
    )
}

#[test]
fn each_referenced_result_is_read_with_its_own_dictionary() {
    let consumer = Interner::new();
    let first = Interner::new();
    let second = Interner::new();
    let alpha = fid(&first, "alpha");
    let beta = fid(&second, "beta");
    assert_eq!(alpha, beta, "both dictionaries issue the same first id");

    let mut refs: TMap<OpSlot, QueryResult> = new_map();
    refs.insert(
        OpSlot(0),
        QueryResult::records_only(vec![QueryRecord::Direct(mpack!({"alpha": 1}))]),
    );
    refs.insert(
        OpSlot(1),
        QueryResult::records_only(vec![QueryRecord::Direct(mpack!({"beta": 2}))]),
    );
    let mut producers = Producers::default();
    producers.insert(OpSlot(0), named_by(first));
    producers.insert(OpSlot(1), named_by(second));
    let ctx = FilterContext::new(&consumer, &refs).with_producers(Some(Arc::new(producers)));

    for (op, field, expected) in [(0, alpha, 1), (1, beta, 2)] {
        let value = FilterValue::query_ref_with_path(
            OpSlot(op),
            vec![NavStep::Index(0), NavStep::Field(field)],
        );
        assert_eq!(
            resolve_filter_query(&value, &InnerValue::Null, &ctx),
            Some(QueryValue::Int(expected))
        );
    }
}

/// A container over two repositories: each nested result has its own
/// dictionary, and the same field id means a different name in each.
#[test]
fn nested_results_of_two_repositories_are_named_apart() {
    let consumer = Interner::new();
    let first = Interner::new();
    let second = Interner::new();
    let alpha = fid(&first, "alpha");
    assert_eq!(alpha, fid(&second, "beta"));

    let row = || {
        let mut fields = TMap::default();
        fields.insert(alpha, DVal::Int(5));
        QueryResult::records_only(vec![QueryRecord::Full(DVal::Map(fields), None)])
    };
    let children = BTreeMap::from([(OpSlot(0), row()), (OpSlot(1), row())]);
    let mut refs: TMap<OpSlot, QueryResult> = new_map();
    refs.insert(
        OpSlot(0),
        QueryResult::with_value(QueryResultValue::SubBatch(children)),
    );
    let mut nested = Producers::default();
    nested.insert(OpSlot(0), named_by(first));
    nested.insert(OpSlot(1), named_by(second));
    let mut producers = Producers::default();
    producers.insert(OpSlot(0), ResultNames::new(None, nested));
    let ctx = FilterContext::new(&consumer, &refs).with_producers(Some(Arc::new(producers)));

    for (child, name) in [(0, "alpha"), (1, "beta")] {
        let value = FilterValue::query_ref_with_path(
            OpSlot(0),
            vec![NavStep::NestedResult(OpSlot(child)), NavStep::Index(0)],
        );
        let mut expected = new_map();
        expected.insert(name.to_string(), QueryValue::Int(5));
        assert_eq!(
            resolve_filter_query(&value, &InnerValue::Null, &ctx),
            Some(QueryValue::Map(expected))
        );
    }
}

/// SELECT functions and aggregate inputs build their own contexts; both keep
/// the producers.
#[test]
fn select_expressions_and_aggregate_inputs_use_the_producers_dictionary() {
    let consumer = Interner::new();
    let producer = Interner::new();
    let word = fid(&producer, "word");
    let count = fid(&producer, "count");

    let mut refs: TMap<OpSlot, QueryResult> = new_map();
    refs.insert(
        OpSlot(0),
        QueryResult::records_only(vec![QueryRecord::Direct(
            mpack!({"word": "ab", "count": 7}),
        )]),
    );
    let mut producers = Producers::default();
    producers.insert(OpSlot(0), named_by(producer));
    let ctx = FilterContext::new(&consumer, &refs).with_producers(Some(Arc::new(producers)));
    let referenced = |field| {
        FilterValue::query_ref_with_path(OpSlot(0), vec![NavStep::Index(0), NavStep::Field(field)])
    };
    let row = InnerValue::Map(new_map());

    let select = Select {
        items: vec![SelectItem::Function {
            name: "strings/upper".to_string(),
            args: vec![referenced(word)],
            alias: OutputSlot(0),
        }],
        distinct: false,
    };
    let projection = SelectProjection::new_with_context(
        &select,
        &consumer,
        ScalarResolver::builtins_only(),
        Some(&ctx),
    )
    .unwrap();
    let projected = projection.project_value(&row, &consumer).unwrap();
    let QueryValue::Map(projected) = projected else {
        panic!("a projected row is a map");
    };
    assert_eq!(
        projected.values().next(),
        Some(&QueryValue::Str("AB".to_string()))
    );

    let sum = Select {
        items: vec![SelectItem::Aggregate {
            func: AggFunc::Sum,
            field: AggregateField::All,
            input: Some(referenced(count)),
            alias: OutputSlot(0),
            distinct: false,
        }],
        distinct: false,
    };
    let records = vec![(RecordId::new(), row.to_bytes().unwrap())];
    let total = apply_aggregate_all_with_context(&records, &sum, &consumer, &ctx).unwrap();
    assert_eq!(total[0].get("sum"), Some(&QueryValue::Int(7)));
}
