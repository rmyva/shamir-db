use shamir_query_types::filter::filter_value::ReactiveEventField;
use shamir_query_types::filter::{Filter, FilterValue};
use shamir_query_types::read::{BindingSlot, FieldId, FieldTarget, IdPath, ReadQuery};
use shamir_types::core::interner::Interner;

use super::super::ShapeKey;
use crate::query::batch::BatchOp;

fn key(query: &ReadQuery, interner: &Interner) -> [u8; 16] {
    ShapeKey::fold(&BatchOp::Read(query.clone()), "t", interner).into_bytes()
}

fn field_id(interner: &Interner, name: &str) -> FieldId {
    FieldId::new(interner.get_ind(name).expect("field interned").id()).unwrap()
}

fn source(interner: &Interner, name: &str) -> FieldTarget {
    FieldTarget::Source(IdPath::new(vec![field_id(interner, name)]).unwrap())
}

fn eq(interner: &Interner, field: &str, value: FilterValue) -> Filter {
    Filter::Eq {
        field: source(interner, field),
        value,
    }
}

/// A `Param` binding and a reactive event field are both "not a literal":
/// the shape fold must collapse them into the same non-literal bucket, and
/// that bucket must still differ from a plain literal (`Int`).
#[test]
fn param_and_reactive_filter_values_share_one_non_literal_shape() {
    let interner = Interner::default();
    interner.touch_ind("age").unwrap();

    let param = ReadQuery::new("t").filter(eq(
        &interner,
        "age",
        FilterValue::Param {
            slot: BindingSlot(0),
        },
    ));
    let reactive = ReadQuery::new("t").filter(eq(
        &interner,
        "age",
        FilterValue::Reactive {
            field: ReactiveEventField::CommitVersion,
        },
    ));
    assert_eq!(
        key(&param, &interner),
        key(&reactive, &interner),
        "Param and Reactive must fold to the same non-literal shape"
    );

    let literal = ReadQuery::new("t").filter(eq(&interner, "age", FilterValue::Int(1)));
    assert_ne!(
        key(&param, &interner),
        key(&literal, &interner),
        "non-literal values must not fold together with a literal"
    );
    assert_ne!(key(&reactive, &interner), key(&literal, &interner));
}
