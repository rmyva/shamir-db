use shamir_query_types::filter::{Filter, FilterValue, ValueCompareOp};
use shamir_query_types::read::{
    AggregateField, BindingSlot, FieldId, FieldTarget, IdPath, OutputSlot, ReadQuery, Select,
    SelectItem,
};
use shamir_query_types::write::{DVal, UpdateOp};
use shamir_types::core::interner::Interner;
use shamir_types::types::common::{new_map, TMap};

use super::super::ShapeKey;
use crate::query::batch::BatchOp;

fn key(query: &ReadQuery, interner: &Interner) -> [u8; 16] {
    ShapeKey::fold(&BatchOp::Read(query.clone()), "t", interner).into_bytes()
}

fn field_id(interner: &Interner, name: &str) -> FieldId {
    FieldId::new(interner.get_ind(name).expect("field interned").id()).unwrap()
}

fn source_path(interner: &Interner, name: &str) -> IdPath {
    IdPath::new(vec![field_id(interner, name)]).unwrap()
}

fn source(interner: &Interner, name: &str) -> FieldTarget {
    FieldTarget::Source(source_path(interner, name))
}

fn eq(interner: &Interner, field: &str, value: FilterValue) -> Filter {
    Filter::Eq {
        field: source(interner, field),
        value,
    }
}

#[test]
fn shape_folding_same_shape_diff_literals() {
    let interner = Interner::default();
    interner.touch_ind("age").unwrap();
    interner.touch_ind("other").unwrap();

    let low = ReadQuery::new("t").filter(eq(&interner, "age", FilterValue::Int(5)));
    let high = ReadQuery::new("t").filter(eq(&interner, "age", FilterValue::Int(999)));
    assert_eq!(key(&low, &interner), key(&high, &interner));

    let greater = ReadQuery::new("t").filter(Filter::Gt {
        field: source(&interner, "age"),
        value: FilterValue::Int(5),
    });
    assert_ne!(key(&greater, &interner), key(&low, &interner));

    let ordered = ReadQuery::new("t").filter(Filter::And {
        filters: vec![
            eq(&interner, "age", FilterValue::Int(5)),
            eq(&interner, "other", FilterValue::Int(1)),
        ],
    });
    let reversed = ReadQuery::new("t").filter(Filter::And {
        filters: vec![
            eq(&interner, "other", FilterValue::Int(1)),
            eq(&interner, "age", FilterValue::Int(5)),
        ],
    });
    assert_ne!(key(&ordered, &interner), key(&reversed, &interner));

    let first_text =
        ReadQuery::new("t").filter(eq(&interner, "age", FilterValue::String("alpha".into())));
    let second_text =
        ReadQuery::new("t").filter(eq(&interner, "age", FilterValue::String("beta".into())));
    assert_eq!(key(&first_text, &interner), key(&second_text, &interner));

    let first_param = ReadQuery::new("t").filter(eq(
        &interner,
        "age",
        FilterValue::Param {
            slot: BindingSlot(0),
        },
    ));
    let second_param = ReadQuery::new("t").filter(eq(
        &interner,
        "age",
        FilterValue::Param {
            slot: BindingSlot(1),
        },
    ));
    assert_eq!(key(&first_param, &interner), key(&second_param, &interner));
}

/// mutant: `SelectItem::AggregateFn` dropping its `distinct` flag (the pre-change fold) — `median(x)` and `median(distinct x)` fold to one key and the `assert_ne!` fails.
#[test]
fn aggregate_fn_distinct_is_folded() {
    let interner = Interner::default();
    interner.touch_ind("age").unwrap();

    let item = |interner: &Interner, distinct: bool| SelectItem::AggregateFn {
        name: "median".to_string(),
        field: AggregateField::Field(source_path(interner, "age")),
        input: None,
        args: Vec::new(),
        alias: OutputSlot(0),
        distinct,
    };
    let query = |interner: &Interner, distinct: bool| {
        ReadQuery::new("t").select(Select {
            items: vec![item(interner, distinct)],
            distinct: false,
        })
    };

    assert_ne!(
        key(&query(&interner, false), &interner),
        key(&query(&interner, true), &interner),
        "distinct must be part of the aggregate-function shape"
    );
    // Control: the same non-distinct item twice folds equal, so the `assert_ne!`
    // above cannot pass by the whole arm hashing differently.
    assert_eq!(
        key(&query(&interner, false), &interner),
        key(&query(&interner, false), &interner)
    );
}

#[test]
fn golden_value_compare_read_shape_is_pinned() {
    let interner = Interner::default();
    let query = ReadQuery::new("orders").filter(Filter::ValueCompare {
        left: FilterValue::Int(5),
        cmp: ValueCompareOp::Eq,
        right: FilterValue::Int(6),
    });
    let folded = ShapeKey::fold(&BatchOp::Read(query), "orders", &interner);
    assert_eq!(folded.to_hex(), "ed003f45996653fa69dc7b2be1af78af");
}

/// Under the numeric field-id contract the fold folds each segment's raw
/// ID (design §C: feed `InternerKey::new(F)` directly, cache keyed by
/// Inc), so distinct field IDs fold to DISTINCT shape keys — the named-era
/// "unknown spelling" collapse no longer applies (there is no spelling to
/// look up). Values still do not affect the shape, and the fold never
/// interns anything.
#[test]
fn distinct_ids_fold_distinct_keys_and_never_intern() {
    let interner = Interner::default();
    let before = interner.len();
    let mut keys = Vec::new();
    for index in 0..10 {
        let id = FieldId::new(10_000 + index).unwrap();
        let query = ReadQuery::new("t").filter(Filter::Eq {
            field: FieldTarget::Source(IdPath::new(vec![id]).unwrap()),
            value: FilterValue::Int(1),
        });
        keys.push(key(&query, &interner));
        assert!(interner.get_ind(format!("missing_{index}")).is_none());
    }
    assert!(
        keys.windows(2).all(|pair| pair[0] != pair[1]),
        "distinct field IDs must fold to distinct shape keys"
    );
    assert_eq!(interner.len(), before);

    // A different literal must not change the shape.
    let other_value = ReadQuery::new("t").filter(Filter::Eq {
        field: FieldTarget::Source(IdPath::new(vec![FieldId::new(10_000).unwrap()]).unwrap()),
        value: FilterValue::Int(999),
    });
    assert_eq!(key(&other_value, &interner), keys[0]);
}

fn update_key(update: UpdateOp, interner: &Interner) -> [u8; 16] {
    ShapeKey::fold(&BatchOp::Update(update), "t", interner).into_bytes()
}

fn update_with(fields: TMap<FieldId, DVal>) -> UpdateOp {
    UpdateOp {
        update: shamir_query_types::TableRef::new("t"),
        where_clause: None,
        set: DVal::Map(fields),
        select: None,
        expected_version: None,
    }
}

/// The update fold uses the `set` map's insertion order (the map is an
/// order-preserving `IndexMap`) and never folds the values; the third map
/// differs from `ordered` only in VALUES.
#[test]
fn update_set_keys_fold_in_map_insertion_order_without_values() {
    let interner = Interner::default();
    interner.touch_ind("alpha").unwrap();
    interner.touch_ind("beta").unwrap();

    let mut unordered: TMap<FieldId, DVal> = new_map();
    unordered.insert(field_id(&interner, "beta"), DVal::Int(1));
    unordered.insert(field_id(&interner, "alpha"), DVal::Int(2));

    let mut ordered: TMap<FieldId, DVal> = new_map();
    ordered.insert(field_id(&interner, "alpha"), DVal::Int(9));
    ordered.insert(field_id(&interner, "beta"), DVal::Int(8));

    let mut same_order_new_values: TMap<FieldId, DVal> = new_map();
    same_order_new_values.insert(field_id(&interner, "alpha"), DVal::Int(70));
    same_order_new_values.insert(field_id(&interner, "beta"), DVal::Int(80));

    assert_ne!(
        update_key(update_with(unordered), &interner),
        update_key(update_with(ordered.clone()), &interner)
    );
    assert_eq!(
        update_key(update_with(ordered), &interner),
        update_key(update_with(same_order_new_values), &interner)
    );
}

/// Numeric-contract counterpart of the named-era collapse test: distinct
/// `set` key IDs fold to DISTINCT shape keys (each ID is a distinct field
/// path; the named-era "unknown spelling" collapse no longer applies) and
/// the fold never interns a spelling for the set key (a mutant that
/// interns a `set` key, or drops the key entirely, fails below).
#[test]
fn update_set_distinct_ids_fold_distinct_keys_and_never_intern() {
    let interner = Interner::default();
    let before = interner.len();
    let first = {
        let mut fields: TMap<FieldId, DVal> = new_map();
        fields.insert(FieldId::new(10_000).unwrap(), DVal::Int(1));
        update_key(update_with(fields), &interner)
    };
    let second = {
        let mut fields: TMap<FieldId, DVal> = new_map();
        fields.insert(FieldId::new(10_001).unwrap(), DVal::Int(2));
        update_key(update_with(fields), &interner)
    };
    assert_ne!(
        first, second,
        "distinct set IDs must fold to distinct shape keys"
    );
    assert_eq!(interner.len(), before, "the fold never interns a set key");
    assert!(interner.get_ind("missing_alpha").is_none());
    assert!(interner.get_ind("missing_beta").is_none());
}

/// Kills the mutant that folds a field reference as an unknown path or drops the
/// interned segment id from a known path.
#[test]
fn golden_read_shape_with_a_field_reference_is_pinned() {
    let interner = Interner::default();
    interner.touch_ind("age").unwrap();
    assert_eq!(
        interner.get_ind("age").expect("age interned").id(),
        1,
        "the golden hex below assumes the interner's first id is 1"
    );
    let query = ReadQuery::new("orders").filter(Filter::Eq {
        field: source(&interner, "age"),
        value: FilterValue::Int(5),
    });
    let folded = ShapeKey::fold(&BatchOp::Read(query), "orders", &interner);
    // Derived from the independent shape-key script output (FK1: the fold
    // carries the resolved numeric field id, here 1 for `age`).
    assert_eq!(folded.to_hex(), "c9dd27e32567849561d2b44c2c867c0e");
}
