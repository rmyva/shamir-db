//! Unit tests for `FieldRule::check` — type assertions and constraint checks.
//!
//! All tests use [`OwnedFields`] (backed by `QueryValue::Map`) because it is
//! the simplest to construct and covers the INSERT/UPDATE path.

use shamir_query_types::wire::WireFaultCode;
use shamir_types::types::common::{new_map, new_set};
use shamir_types::types::value::QueryValue;

use crate::validator::encode::Validation;
use crate::validator::record_fields::OwnedFields;
use crate::validator::schema::constraints::{Constraints, Num};
use crate::validator::schema::field_rule::FieldRule;
use crate::validator::schema::type_tag::TypeTag;
use crate::validator::tests::support::{fid_path, lazy_dict};

// ── helpers ─────────────────────────────────────────────────────────────────

fn fields_from(pairs: Vec<(&str, QueryValue)>) -> QueryValue {
    let mut m = new_map();
    for (k, v) in pairs {
        m.insert(k.to_string(), v);
    }
    QueryValue::Map(m)
}

/// Repo scope slot for rule-check fixtures.
const REPO: u64 = 0;

fn check_rule(rule: &FieldRule, qv: &QueryValue) -> Validation {
    let fields = OwnedFields::new(qv, lazy_dict());
    let mut v = Validation::accept();
    rule.check(&fields, rule.path.segments(), REPO, None, &mut v);
    v
}

fn simple_rule(path: &str, ty: TypeTag) -> FieldRule {
    FieldRule {
        path: fid_path(&[path]),
        ty,
        constraints: Constraints::default(),
        keyset_safe: false,
    }
}

// ── Type tag checks ─────────────────────────────────────────────────────────

#[test]
fn string_accepts_str() {
    let rule = simple_rule("name", TypeTag::String);
    let qv = fields_from(vec![("name", QueryValue::Str("alice".into()))]);
    assert!(check_rule(&rule, &qv).is_ok());
}

#[test]
fn string_rejects_int() {
    let rule = simple_rule("name", TypeTag::String);
    let qv = fields_from(vec![("name", QueryValue::Int(42))]);
    let v = check_rule(&rule, &qv);
    assert!(!v.is_ok());
    assert_eq!(v.errors[0].0.code, WireFaultCode::TypeMismatch);
}

#[test]
fn int_accepts_int() {
    let rule = simple_rule("age", TypeTag::Int);
    let qv = fields_from(vec![("age", QueryValue::Int(25))]);
    assert!(check_rule(&rule, &qv).is_ok());
}

#[test]
fn int_rejects_str() {
    let rule = simple_rule("age", TypeTag::Int);
    let qv = fields_from(vec![("age", QueryValue::Str("twenty".into()))]);
    let v = check_rule(&rule, &qv);
    assert_eq!(v.errors[0].0.code, WireFaultCode::TypeMismatch);
}

#[test]
fn f64_accepts_f64() {
    let rule = simple_rule("score", TypeTag::F64);
    let qv = fields_from(vec![("score", QueryValue::F64(2.72))]);
    assert!(check_rule(&rule, &qv).is_ok());
}

#[test]
fn f64_rejects_int() {
    let rule = simple_rule("score", TypeTag::F64);
    let qv = fields_from(vec![("score", QueryValue::Int(3))]);
    let v = check_rule(&rule, &qv);
    assert_eq!(v.errors[0].0.code, WireFaultCode::TypeMismatch);
}

#[test]
fn bool_accepts_bool() {
    let rule = simple_rule("active", TypeTag::Bool);
    let qv = fields_from(vec![("active", QueryValue::Bool(true))]);
    assert!(check_rule(&rule, &qv).is_ok());
}

#[test]
fn bool_rejects_str() {
    let rule = simple_rule("active", TypeTag::Bool);
    let qv = fields_from(vec![("active", QueryValue::Str("true".into()))]);
    let v = check_rule(&rule, &qv);
    assert_eq!(v.errors[0].0.code, WireFaultCode::TypeMismatch);
}

#[test]
fn bin_accepts_bin() {
    let rule = simple_rule("data", TypeTag::Bin);
    let qv = fields_from(vec![("data", QueryValue::Bin(vec![0xDE, 0xAD]))]);
    assert!(check_rule(&rule, &qv).is_ok());
}

#[test]
fn list_accepts_list() {
    let rule = simple_rule("tags", TypeTag::List);
    let qv = fields_from(vec![(
        "tags",
        QueryValue::List(vec![QueryValue::Str("a".into())]),
    )]);
    assert!(check_rule(&rule, &qv).is_ok());
}

#[test]
fn list_rejects_map() {
    let rule = simple_rule("tags", TypeTag::List);
    let qv = fields_from(vec![("tags", QueryValue::Map(new_map()))]);
    let v = check_rule(&rule, &qv);
    assert_eq!(v.errors[0].0.code, WireFaultCode::TypeMismatch);
}

#[test]
fn map_accepts_map() {
    let rule = simple_rule("meta", TypeTag::Map);
    let qv = fields_from(vec![("meta", QueryValue::Map(new_map()))]);
    assert!(check_rule(&rule, &qv).is_ok());
}

#[test]
fn set_accepts_set() {
    let rule = simple_rule("ids", TypeTag::Set);
    let mut s = new_set();
    s.insert(QueryValue::Int(1));
    let qv = fields_from(vec![("ids", QueryValue::Set(s))]);
    assert!(check_rule(&rule, &qv).is_ok());
}

#[test]
fn dec_accepts_dec_on_owned_fields() {
    let rule = simple_rule("price", TypeTag::Dec);
    let qv = fields_from(vec![(
        "price",
        QueryValue::Dec(rust_decimal::Decimal::new(1999, 2)),
    )]);
    assert!(check_rule(&rule, &qv).is_ok());
}

#[test]
fn any_accepts_anything() {
    let rule = simple_rule("x", TypeTag::Any);
    let qv = fields_from(vec![("x", QueryValue::Int(42))]);
    assert!(check_rule(&rule, &qv).is_ok());

    let qv2 = fields_from(vec![("x", QueryValue::Str("hello".into()))]);
    assert!(check_rule(&rule, &qv2).is_ok());
}

// ── Numeric constraints ─────────────────────────────────────────────────────

#[test]
fn int_min_max_accept() {
    let rule = FieldRule {
        path: fid_path(&["age"]),
        ty: TypeTag::Int,
        constraints: Constraints {
            min: Some(Num::Int(0)),
            max: Some(Num::Int(150)),
            ..Default::default()
        },
        keyset_safe: false,
    };
    let qv = fields_from(vec![("age", QueryValue::Int(25))]);
    assert!(check_rule(&rule, &qv).is_ok());
}

#[test]
fn int_min_reject() {
    let rule = FieldRule {
        path: fid_path(&["age"]),
        ty: TypeTag::Int,
        constraints: Constraints {
            min: Some(Num::Int(0)),
            ..Default::default()
        },
        keyset_safe: false,
    };
    let qv = fields_from(vec![("age", QueryValue::Int(-1))]);
    let v = check_rule(&rule, &qv);
    assert_eq!(v.errors[0].0.code, WireFaultCode::OutOfRange);
}

#[test]
fn int_max_reject() {
    let rule = FieldRule {
        path: fid_path(&["age"]),
        ty: TypeTag::Int,
        constraints: Constraints {
            max: Some(Num::Int(150)),
            ..Default::default()
        },
        keyset_safe: false,
    };
    let qv = fields_from(vec![("age", QueryValue::Int(200))]);
    let v = check_rule(&rule, &qv);
    assert_eq!(v.errors[0].0.code, WireFaultCode::OutOfRange);
}

#[test]
fn int_unsigned_reject_negative() {
    let rule = FieldRule {
        path: fid_path(&["count"]),
        ty: TypeTag::Int,
        constraints: Constraints {
            unsigned: true,
            ..Default::default()
        },
        keyset_safe: false,
    };
    let qv = fields_from(vec![("count", QueryValue::Int(-5))]);
    let v = check_rule(&rule, &qv);
    assert_eq!(v.errors[0].0.code, WireFaultCode::OutOfRange);
}

#[test]
fn int_unsigned_accept_zero() {
    let rule = FieldRule {
        path: fid_path(&["count"]),
        ty: TypeTag::Int,
        constraints: Constraints {
            unsigned: true,
            ..Default::default()
        },
        keyset_safe: false,
    };
    let qv = fields_from(vec![("count", QueryValue::Int(0))]);
    assert!(check_rule(&rule, &qv).is_ok());
}

#[test]
fn f64_min_max_accept() {
    let rule = FieldRule {
        path: fid_path(&["score"]),
        ty: TypeTag::F64,
        constraints: Constraints {
            min: Some(Num::F64(0.0)),
            max: Some(Num::F64(100.0)),
            ..Default::default()
        },
        keyset_safe: false,
    };
    let qv = fields_from(vec![("score", QueryValue::F64(50.5))]);
    assert!(check_rule(&rule, &qv).is_ok());
}

#[test]
fn f64_out_of_range() {
    let rule = FieldRule {
        path: fid_path(&["score"]),
        ty: TypeTag::F64,
        constraints: Constraints {
            max: Some(Num::F64(100.0)),
            ..Default::default()
        },
        keyset_safe: false,
    };
    let qv = fields_from(vec![("score", QueryValue::F64(100.1))]);
    let v = check_rule(&rule, &qv);
    assert_eq!(v.errors[0].0.code, WireFaultCode::OutOfRange);
}

// ── String constraints ──────────────────────────────────────────────────────

#[test]
fn string_exact_len_accept() {
    let rule = FieldRule {
        path: fid_path(&["zip"]),
        ty: TypeTag::String,
        constraints: Constraints {
            len: Some(5),
            ..Default::default()
        },
        keyset_safe: false,
    };
    let qv = fields_from(vec![("zip", QueryValue::Str("12345".into()))]);
    assert!(check_rule(&rule, &qv).is_ok());
}

#[test]
fn string_exact_len_reject() {
    let rule = FieldRule {
        path: fid_path(&["zip"]),
        ty: TypeTag::String,
        constraints: Constraints {
            len: Some(5),
            ..Default::default()
        },
        keyset_safe: false,
    };
    let qv = fields_from(vec![("zip", QueryValue::Str("1234".into()))]);
    let v = check_rule(&rule, &qv);
    assert_eq!(v.errors[0].0.code, WireFaultCode::WrongLength);
}

#[test]
fn string_max_len_accept() {
    let rule = FieldRule {
        path: fid_path(&["name"]),
        ty: TypeTag::String,
        constraints: Constraints {
            max_len: Some(10),
            ..Default::default()
        },
        keyset_safe: false,
    };
    let qv = fields_from(vec![("name", QueryValue::Str("alice".into()))]);
    assert!(check_rule(&rule, &qv).is_ok());
}

#[test]
fn string_max_len_reject() {
    let rule = FieldRule {
        path: fid_path(&["name"]),
        ty: TypeTag::String,
        constraints: Constraints {
            max_len: Some(3),
            ..Default::default()
        },
        keyset_safe: false,
    };
    let qv = fields_from(vec![("name", QueryValue::Str("alice".into()))]);
    let v = check_rule(&rule, &qv);
    assert_eq!(v.errors[0].0.code, WireFaultCode::TooLong);
}

#[test]
fn string_min_len_reject() {
    let rule = FieldRule {
        path: fid_path(&["name"]),
        ty: TypeTag::String,
        constraints: Constraints {
            min_len: Some(5),
            ..Default::default()
        },
        keyset_safe: false,
    };
    let qv = fields_from(vec![("name", QueryValue::Str("ab".into()))]);
    let v = check_rule(&rule, &qv);
    assert_eq!(v.errors[0].0.code, WireFaultCode::TooShort);
}

// ── Collection constraints ──────────────────────────────────────────────────

#[test]
fn list_exact_len_accept() {
    let rule = FieldRule {
        path: fid_path(&["items"]),
        ty: TypeTag::List,
        constraints: Constraints {
            len: Some(2),
            ..Default::default()
        },
        keyset_safe: false,
    };
    let qv = fields_from(vec![(
        "items",
        QueryValue::List(vec![QueryValue::Int(1), QueryValue::Int(2)]),
    )]);
    assert!(check_rule(&rule, &qv).is_ok());
}

#[test]
fn list_exact_len_reject() {
    let rule = FieldRule {
        path: fid_path(&["items"]),
        ty: TypeTag::List,
        constraints: Constraints {
            len: Some(2),
            ..Default::default()
        },
        keyset_safe: false,
    };
    let qv = fields_from(vec![("items", QueryValue::List(vec![QueryValue::Int(1)]))]);
    let v = check_rule(&rule, &qv);
    assert_eq!(v.errors[0].0.code, WireFaultCode::WrongLength);
}

#[test]
fn list_max_len_reject() {
    let rule = FieldRule {
        path: fid_path(&["items"]),
        ty: TypeTag::List,
        constraints: Constraints {
            max_len: Some(1),
            ..Default::default()
        },
        keyset_safe: false,
    };
    let qv = fields_from(vec![(
        "items",
        QueryValue::List(vec![QueryValue::Int(1), QueryValue::Int(2)]),
    )]);
    let v = check_rule(&rule, &qv);
    assert_eq!(v.errors[0].0.code, WireFaultCode::TooLong);
}

#[test]
fn list_min_len_reject() {
    let rule = FieldRule {
        path: fid_path(&["items"]),
        ty: TypeTag::List,
        constraints: Constraints {
            min_len: Some(3),
            ..Default::default()
        },
        keyset_safe: false,
    };
    let qv = fields_from(vec![("items", QueryValue::List(vec![QueryValue::Int(1)]))]);
    let v = check_rule(&rule, &qv);
    assert_eq!(v.errors[0].0.code, WireFaultCode::TooShort);
}

// ── array_of ────────────────────────────────────────────────────────────────

#[test]
fn array_of_string_accept() {
    let rule = FieldRule {
        path: fid_path(&["tags"]),
        ty: TypeTag::List,
        constraints: Constraints {
            array_of: Some(TypeTag::String),
            ..Default::default()
        },
        keyset_safe: false,
    };
    let qv = fields_from(vec![(
        "tags",
        QueryValue::List(vec![
            QueryValue::Str("a".into()),
            QueryValue::Str("b".into()),
        ]),
    )]);
    assert!(check_rule(&rule, &qv).is_ok());
}

#[test]
fn array_of_string_reject_mixed() {
    let rule = FieldRule {
        path: fid_path(&["tags"]),
        ty: TypeTag::List,
        constraints: Constraints {
            array_of: Some(TypeTag::String),
            ..Default::default()
        },
        keyset_safe: false,
    };
    let qv = fields_from(vec![(
        "tags",
        QueryValue::List(vec![QueryValue::Str("a".into()), QueryValue::Int(42)]),
    )]);
    let v = check_rule(&rule, &qv);
    assert_eq!(v.errors[0].0.code, WireFaultCode::TypeMismatch);
}

#[test]
fn array_of_int_accept_empty() {
    let rule = FieldRule {
        path: fid_path(&["ids"]),
        ty: TypeTag::List,
        constraints: Constraints {
            array_of: Some(TypeTag::Int),
            ..Default::default()
        },
        keyset_safe: false,
    };
    let qv = fields_from(vec![("ids", QueryValue::List(vec![]))]);
    assert!(check_rule(&rule, &qv).is_ok());
}

// ── one_of ──────────────────────────────────────────────────────────────────

#[test]
fn one_of_accept() {
    let rule = FieldRule {
        path: fid_path(&["status"]),
        ty: TypeTag::String,
        constraints: Constraints {
            one_of: Some(vec![
                QueryValue::Str("active".into()),
                QueryValue::Str("inactive".into()),
            ]),
            ..Default::default()
        },
        keyset_safe: false,
    };
    let qv = fields_from(vec![("status", QueryValue::Str("active".into()))]);
    assert!(check_rule(&rule, &qv).is_ok());
}

#[test]
fn one_of_reject() {
    let rule = FieldRule {
        path: fid_path(&["status"]),
        ty: TypeTag::String,
        constraints: Constraints {
            one_of: Some(vec![
                QueryValue::Str("active".into()),
                QueryValue::Str("inactive".into()),
            ]),
            ..Default::default()
        },
        keyset_safe: false,
    };
    let qv = fields_from(vec![("status", QueryValue::Str("deleted".into()))]);
    let v = check_rule(&rule, &qv);
    assert_eq!(v.errors[0].0.code, WireFaultCode::NotInEnum);
}

#[test]
fn one_of_int_accept() {
    let rule = FieldRule {
        path: fid_path(&["priority"]),
        ty: TypeTag::Int,
        constraints: Constraints {
            one_of: Some(vec![
                QueryValue::Int(1),
                QueryValue::Int(2),
                QueryValue::Int(3),
            ]),
            ..Default::default()
        },
        keyset_safe: false,
    };
    let qv = fields_from(vec![("priority", QueryValue::Int(2))]);
    assert!(check_rule(&rule, &qv).is_ok());
}

#[test]
fn one_of_const_single_element() {
    let rule = FieldRule {
        path: fid_path(&["version"]),
        ty: TypeTag::Int,
        constraints: Constraints {
            one_of: Some(vec![QueryValue::Int(1)]),
            ..Default::default()
        },
        keyset_safe: false,
    };
    let qv = fields_from(vec![("version", QueryValue::Int(1))]);
    assert!(check_rule(&rule, &qv).is_ok());

    let qv2 = fields_from(vec![("version", QueryValue::Int(2))]);
    let v = check_rule(&rule, &qv2);
    assert_eq!(v.errors[0].0.code, WireFaultCode::NotInEnum);
}

// ── Nested path ─────────────────────────────────────────────────────────────

#[test]
fn nested_path_accepts() {
    let rule = FieldRule {
        path: fid_path(&["address", "zip"]),
        ty: TypeTag::String,
        constraints: Constraints {
            len: Some(5),
            ..Default::default()
        },
        keyset_safe: false,
    };

    let mut addr = new_map();
    addr.insert("zip".to_string(), QueryValue::Str("12345".into()));
    let qv = fields_from(vec![("address", QueryValue::Map(addr))]);
    assert!(check_rule(&rule, &qv).is_ok());
}

#[test]
fn nested_path_wrong_type() {
    let rule = FieldRule {
        path: fid_path(&["address", "zip"]),
        ty: TypeTag::String,
        constraints: Constraints::default(),
        keyset_safe: false,
    };

    let mut addr = new_map();
    addr.insert("zip".to_string(), QueryValue::Int(12345));
    let qv = fields_from(vec![("address", QueryValue::Map(addr))]);
    let v = check_rule(&rule, &qv);
    assert_eq!(v.errors[0].0.code, WireFaultCode::TypeMismatch);
}

#[test]
fn one_of_hash_matches_query_value_equality() {
    let nan_a = QueryValue::F64(f64::NAN);
    let nan_b = QueryValue::F64(f64::from_bits(0x7ff8_0000_0000_0001));
    let mut map_a = new_map();
    map_a.insert("a".to_owned(), nan_a.clone());
    map_a.insert("b".to_owned(), QueryValue::F64(-0.0));
    let mut map_b = new_map();
    map_b.insert("b".to_owned(), QueryValue::F64(0.0));
    map_b.insert("a".to_owned(), nan_b.clone());
    let mut set_a = new_set();
    set_a.insert(nan_a.clone());
    set_a.insert(QueryValue::Int(2));
    let mut set_b = new_set();
    set_b.insert(QueryValue::Int(2));
    set_b.insert(nan_b.clone());
    let pairs = vec![
        (nan_a, nan_b),
        (QueryValue::F64(-0.0), QueryValue::F64(0.0)),
        (
            QueryValue::List(vec![QueryValue::F64(-0.0)]),
            QueryValue::List(vec![QueryValue::F64(0.0)]),
        ),
        (QueryValue::Set(set_a), QueryValue::Set(set_b)),
        (QueryValue::Map(map_a), QueryValue::Map(map_b)),
    ];
    for (allowed, probe) in pairs {
        assert_eq!(allowed, probe);
        let set = crate::validator::schema::one_of_set::OneOfSet::build(Some(&[
            allowed.clone(),
            probe.clone(),
        ]))
        .unwrap();
        assert_eq!(set.residual_len(), 1);
        assert!(set.contains_materialized(&probe));
        if let QueryValue::F64(f) = probe {
            assert!(set.contains_scalar(shamir_types::record_view::ScalarRef::F64(f)));
        }
    }
}

#[test]
fn one_of_optimized_matches_fallback_for_float_and_containers() {
    let values = vec![
        QueryValue::F64(f64::NAN),
        QueryValue::F64(-0.0),
        QueryValue::F64(1.5),
        QueryValue::Int(1),
        QueryValue::List(vec![QueryValue::F64(f64::NAN)]),
        QueryValue::List(vec![QueryValue::F64(3.0)]),
    ];
    for allowed in &values {
        let mut rule = simple_rule("x", TypeTag::Any);
        rule.constraints.one_of = Some(vec![allowed.clone()]);
        let set = crate::validator::schema::one_of_set::OneOfSet::build(
            rule.constraints.one_of.as_deref(),
        );
        for probe in &values {
            let qv = fields_from(vec![("x", probe.clone())]);
            let fields = OwnedFields::new(&qv, lazy_dict());
            let mut fast = Validation::accept();
            let mut fallback = Validation::accept();
            rule.check(&fields, rule.path.segments(), REPO, set.as_ref(), &mut fast);
            rule.check(&fields, rule.path.segments(), REPO, None, &mut fallback);
            assert_eq!(
                fast.is_ok(),
                fallback.is_ok(),
                "allowed={allowed:?}, probe={probe:?}"
            );
        }
    }
}

#[test]
fn a_decimal_is_held_by_its_bounds() {
    let mut rule = simple_rule("price", TypeTag::Dec);
    rule.constraints.min = Some(Num::F64(1.5));
    rule.constraints.max = Some(Num::Int(10));
    let decimal = |units: i64| {
        let value = QueryValue::Dec(rust_decimal::Decimal::new(units, 2));
        check_rule(&rule, &fields_from(vec![("price", value)]))
    };

    assert!(decimal(150).is_ok());
    assert!(decimal(1000).is_ok());
    for refused in [149, 1001] {
        let v = decimal(refused);
        assert_eq!(v.errors[0].0.code, WireFaultCode::OutOfRange, "{refused}");
    }
}
