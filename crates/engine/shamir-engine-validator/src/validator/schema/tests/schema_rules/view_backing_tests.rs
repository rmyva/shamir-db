//! Rules over the stored record bytes ([`ViewFields`]), the backing of the
//! write path: map values, bounds of the other numeric kind and big integers.

use shamir_query_types::wire::codec::wire_encode;
use shamir_query_types::write::DVal;
use shamir_types::codecs::interned::query_value_to_inner;
use shamir_types::record_view::RecordView;
use shamir_types::types::common::{new_map, TMap};
use shamir_types::types::value::QueryValue;

use crate::validator::encode::Validation;
use crate::validator::record_fields::ViewFields;
use crate::validator::schema::constraints::{Constraints, Num};
use crate::validator::schema::cross_field::{CompareOp, CrossFieldCompare};
use crate::validator::schema::field_rule::FieldRule;
use crate::validator::schema::type_tag::TypeTag;
use crate::validator::tests::support::{fid, fid_path, lazy_dict};

fn map(key: &str, value: QueryValue) -> QueryValue {
    let mut m = new_map();
    m.insert(key.to_string(), value);
    QueryValue::Map(m)
}

/// Whether the rule on `x` accepts `value`.
fn accepts(ty: TypeTag, constraints: Constraints, value: QueryValue) -> bool {
    let rule = FieldRule {
        path: fid_path(&["x"]),
        ty,
        constraints,
        keyset_safe: false,
    };
    let bytes = query_value_to_inner(&map("x", value), lazy_dict())
        .unwrap()
        .to_bytes()
        .unwrap();
    let view = RecordView::new(&bytes).unwrap();
    let fields = ViewFields::new(&view, lazy_dict());
    let mut v = Validation::accept();
    rule.check(&fields, rule.path.segments(), 0, None, &mut v);
    v.is_ok()
}

fn one_of(members: Vec<QueryValue>) -> Constraints {
    Constraints {
        one_of: Some(members),
        ..Default::default()
    }
}

#[test]
fn a_map_value_is_compared_with_the_map_members() {
    let kind = |name: &str| map("kind", QueryValue::Str(name.into()));
    let listed = one_of(vec![kind("a")]);

    assert!(accepts(TypeTag::Map, listed.clone(), kind("a")));
    assert!(!accepts(TypeTag::Map, listed, kind("b")));

    let nested = |name: &str| QueryValue::List(vec![kind(name)]);
    let listed = one_of(vec![nested("a")]);
    assert!(accepts(TypeTag::List, listed.clone(), nested("a")));
    assert!(!accepts(TypeTag::List, listed, nested("b")));
}

#[test]
fn a_null_member_admits_no_map() {
    let value = map("kind", QueryValue::Int(1));
    let listed = one_of(vec![QueryValue::Null]);

    assert!(!accepts(TypeTag::Map, listed, value));
}

#[test]
fn a_bound_of_the_other_numeric_kind_holds() {
    let min = |bound| Constraints {
        min: Some(bound),
        ..Default::default()
    };
    let max = |bound| Constraints {
        max: Some(bound),
        ..Default::default()
    };

    let (int, f64_) = (TypeTag::Int, TypeTag::F64);
    assert!(!accepts(int, min(Num::F64(1.5)), QueryValue::Int(1)));
    assert!(accepts(int, min(Num::F64(1.5)), QueryValue::Int(2)));
    assert!(!accepts(f64_, max(Num::Int(10)), QueryValue::F64(10.5)));
    assert!(accepts(f64_, max(Num::Int(10)), QueryValue::F64(10.0)));
    assert!(!accepts(
        TypeTag::Any,
        min(Num::Int(0)),
        QueryValue::F64(-0.5)
    ));
}

/// Record bytes as an insert sends them: a `u64` above `i64::MAX` stays a number.
fn inserted(values: &[(&str, DVal)]) -> Vec<u8> {
    let mut record = TMap::default();
    for (name, value) in values {
        record.insert(fid(name), value.clone());
    }
    wire_encode(&DVal::Map(record)).unwrap()
}

/// Whether the rule on `x` accepts the inserted record, cross checks included.
fn accepts_insert(ty: TypeTag, constraints: Constraints, values: &[(&str, DVal)]) -> bool {
    let rule = FieldRule {
        path: fid_path(&["x"]),
        ty,
        constraints,
        keyset_safe: false,
    };
    let bytes = inserted(values);
    let view = RecordView::new(&bytes).unwrap();
    let fields = ViewFields::new(&view, lazy_dict());
    let mut v = Validation::accept();
    rule.check_extended(&fields, rule.path.segments(), 0, None, None, &mut v);
    v.is_ok()
}

#[test]
fn a_big_integer_of_an_any_field_is_held_by_the_bounds() {
    let max = Constraints {
        max: Some(Num::Int(100)),
        ..Default::default()
    };
    let min = Constraints {
        min: Some(Num::F64(1.5)),
        unsigned: true,
        ..Default::default()
    };
    let big = [("x", DVal::Uint(u64::MAX))];

    assert!(!accepts_insert(TypeTag::Any, max, &big));
    assert!(accepts_insert(TypeTag::Any, min, &big));
}

#[test]
fn a_comparison_holds_for_a_big_integer_and_refuses_a_container() {
    let le = Constraints {
        compare: Some(CrossFieldCompare::new(fid_path(&["y"]), CompareOp::Le)),
        ..Default::default()
    };
    let holds = |x: DVal, y: DVal| {
        let values = [("x", x), ("y", y)];
        accepts_insert(TypeTag::Any, le.clone(), &values)
    };
    let big = DVal::Uint(u64::MAX);

    assert!(holds(DVal::Int(1), big.clone()));
    assert!(!holds(big.clone(), DVal::Int(1)));
    assert!(holds(big.clone(), big));
    assert!(!holds(DVal::Int(1), DVal::Array(vec![DVal::Int(2)])));
    // A stored rule on a container field keeps doing nothing.
    let stored = [("x", DVal::Array(Vec::new())), ("y", DVal::Int(1))];
    assert!(accepts_insert(TypeTag::List, le, &stored));
}
