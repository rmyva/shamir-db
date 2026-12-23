//! Integration tests for [`SchemaValidator`] as a [`RecordValidator`].
//!
//! Tests the full `validate()` path: required/nullable gating + type checks
//! + constraint checks + error accumulation + DELETE passthrough.

use shamir_query_types::read::FieldId;
use shamir_query_types::wire::WireFaultCode;
use shamir_types::access::Actor;
use shamir_types::types::common::new_map;
use shamir_types::types::value::QueryValue;

use crate::validator::tests::support::{fid, fid_path, lazy_dict};

use crate::validator::encode::Validation;
use crate::validator::record_fields::OwnedFields;
use crate::validator::record_validator::{RecordValidator, ValidatorCtx};
use crate::validator::schema::constraints::Constraints;
use crate::validator::schema::field_rule::FieldRule;
use crate::validator::schema::rule_builder::rule;
use crate::validator::schema::schema_validator::SchemaValidator;
use crate::validator::schema::type_tag::TypeTag;

// ── helpers ─────────────────────────────────────────────────────────────────

fn fields_from(pairs: Vec<(&str, QueryValue)>) -> QueryValue {
    let mut m = new_map();
    for (k, v) in pairs {
        m.insert(k.to_string(), v);
    }
    QueryValue::Map(m)
}

/// Repo scope slot for schema-validator fixtures.
const REPO: u64 = 0;

/// Fixture ids for record/rule names, through the shared fixture dictionary.
fn segs(names: &[&str]) -> Vec<FieldId> {
    names.iter().map(|n| fid(n)).collect()
}

async fn run_schema(rules: Vec<FieldRule>, new_record: Option<&QueryValue>) -> Validation {
    let sv = SchemaValidator::new(rules);
    let actor = Actor::System;
    let ctx = ValidatorCtx::new(&actor, REPO, lazy_dict());

    match new_record {
        Some(qv) => {
            let fields = OwnedFields::new(qv, lazy_dict());
            sv.validate(Some(&fields), None, &ctx).await
        }
        None => sv.validate(None, None, &ctx).await,
    }
}

// ── Empty schema ────────────────────────────────────────────────────────────

#[tokio::test]
async fn empty_schema_accepts_anything() {
    let qv = fields_from(vec![("x", QueryValue::Int(42))]);
    let v = run_schema(vec![], Some(&qv)).await;
    assert!(v.is_ok());
}

// ── Required / nullable ─────────────────────────────────────────────────────

#[tokio::test]
async fn required_field_missing() {
    let rules = vec![rule(segs(&["email"])).string().required().build()];
    let qv = fields_from(vec![("name", QueryValue::Str("alice".into()))]);
    let v = run_schema(rules, Some(&qv)).await;
    assert!(!v.is_ok());
    assert_eq!(v.errors.len(), 1);
    assert_eq!(v.errors[0].0.code, WireFaultCode::MissingRequired);
    assert_eq!(v.errors[0].0.path.as_ref().unwrap(), &fid_path(&["email"]));
}

#[tokio::test]
async fn optional_field_missing_is_ok() {
    let rules = vec![rule(segs(&["email"])).string().build()];
    let qv = fields_from(vec![("name", QueryValue::Str("alice".into()))]);
    let v = run_schema(rules, Some(&qv)).await;
    assert!(v.is_ok());
}

#[tokio::test]
async fn null_field_rejected_when_not_nullable() {
    let rules = vec![rule(segs(&["email"])).string().required().build()];
    let qv = fields_from(vec![("email", QueryValue::Null)]);
    let v = run_schema(rules, Some(&qv)).await;
    assert!(!v.is_ok());
    assert_eq!(v.errors[0].0.code, WireFaultCode::NullNotAllowed);
    assert_eq!(v.errors[0].0.path.as_ref().unwrap(), &fid_path(&["email"]));
}

#[tokio::test]
async fn null_field_accepted_when_nullable() {
    let rules = vec![rule(segs(&["email"]))
        .string()
        .required()
        .nullable()
        .build()];
    let qv = fields_from(vec![("email", QueryValue::Null)]);
    let v = run_schema(rules, Some(&qv)).await;
    assert!(v.is_ok());
}

// ── DELETE passthrough ──────────────────────────────────────────────────────

#[tokio::test]
async fn delete_passthrough() {
    let rules = vec![rule(segs(&["email"])).string().required().build()];
    let v = run_schema(rules, None).await;
    assert!(v.is_ok());
}

// ── Error accumulation ──────────────────────────────────────────────────────

#[tokio::test]
async fn multiple_errors_accumulated() {
    let rules = vec![
        rule(segs(&["email"])).string().required().build(),
        rule(segs(&["age"])).int().required().build(),
        rule(segs(&["name"])).string().required().build(),
    ];
    // All three fields missing.
    let qv = fields_from(vec![]);
    let v = run_schema(rules, Some(&qv)).await;
    assert_eq!(v.errors.len(), 3);
    assert!(v
        .errors
        .iter()
        .all(|e| { e.0.code == WireFaultCode::MissingRequired && e.0.path.is_some() }));
}

#[tokio::test]
async fn mixed_errors() {
    let rules = vec![
        rule(segs(&["email"])).string().required().build(),
        rule(segs(&["age"])).int().min(0).max(150).build(),
    ];
    let qv = fields_from(vec![("age", QueryValue::Int(200))]);
    let v = run_schema(rules, Some(&qv)).await;
    assert_eq!(v.errors.len(), 2);

    // The missing required field and the out-of-range field are reported
    // at their own typed paths, each under its own code.
    let faults: Vec<_> = v
        .errors
        .iter()
        .map(|e| (e.0.code, e.0.path.clone()))
        .collect();
    assert!(faults.contains(&(WireFaultCode::MissingRequired, Some(fid_path(&["email"])))));
    assert!(faults.contains(&(WireFaultCode::OutOfRange, Some(fid_path(&["age"])))));
}

// ── Type + constraint combos ────────────────────────────────────────────────

#[tokio::test]
async fn int_unsigned_via_builder() {
    let rules = vec![rule(segs(&["count"])).int().unsigned().build()];
    let qv = fields_from(vec![("count", QueryValue::Int(-1))]);
    let v = run_schema(rules, Some(&qv)).await;
    assert_eq!(v.errors[0].0.code, WireFaultCode::OutOfRange);
}

#[tokio::test]
async fn string_max_len_via_builder() {
    let rules = vec![rule(segs(&["name"])).string().max_len(5).build()];
    let qv = fields_from(vec![("name", QueryValue::Str("toolongname".into()))]);
    let v = run_schema(rules, Some(&qv)).await;
    assert_eq!(v.errors[0].0.code, WireFaultCode::TooLong);
}

#[tokio::test]
async fn nested_path_check() {
    let rules = vec![rule(segs(&["address", "zip"]))
        .string()
        .len(5)
        .required()
        .build()];
    let mut addr = new_map();
    addr.insert("zip".to_string(), QueryValue::Str("123".into()));
    let qv = fields_from(vec![("address", QueryValue::Map(addr))]);
    let v = run_schema(rules, Some(&qv)).await;
    assert_eq!(v.errors[0].0.code, WireFaultCode::WrongLength);
}

#[tokio::test]
async fn one_of_via_schema() {
    let rules = vec![FieldRule {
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
    }];
    let qv = fields_from(vec![("status", QueryValue::Str("deleted".into()))]);
    let v = run_schema(rules, Some(&qv)).await;
    assert_eq!(v.errors[0].0.code, WireFaultCode::NotInEnum);
}

// ── Audit group 25 / defect 2: precomputed `one_of` set ──────────────────
//
// `SchemaValidator::new` precomputes a `TFxSet`-backed membership set from
// `constraints.one_of` instead of re-scanning the raw `Vec<QueryValue>` per
// record. These tests exercise that path through the REAL `SchemaValidator`
// (not the raw `FieldRule::check` fallback covered by `check_tests.rs`),
// with a LARGE allowed-list, to prove membership stays correct after the
// switch — not just that it's faster.

fn one_of_rule(path: &str, allowed: Vec<QueryValue>) -> FieldRule {
    FieldRule {
        path: fid_path(&[path]),
        ty: TypeTag::String,
        constraints: Constraints {
            one_of: Some(allowed),
            ..Default::default()
        },
        keyset_safe: false,
    }
}

fn large_status_list() -> Vec<QueryValue> {
    (0..1000)
        .map(|i| QueryValue::Str(format!("status_{i}")))
        .collect()
}

#[tokio::test]
async fn one_of_large_list_accepts_present_value() {
    let rules = vec![one_of_rule("status", large_status_list())];
    // A value present near the END of the list — a naive re-check would
    // still find it, but this also exercises the precomputed set's full
    // population (not just an early-list value that a broken partial build
    // could accidentally still contain).
    let qv = fields_from(vec![("status", QueryValue::Str("status_999".into()))]);
    let v = run_schema(rules, Some(&qv)).await;
    assert!(
        v.is_ok(),
        "status_999 is in the allowed list: {:?}",
        v.errors
    );
}

#[tokio::test]
async fn one_of_large_list_rejects_absent_value() {
    let rules = vec![one_of_rule("status", large_status_list())];
    let qv = fields_from(vec![("status", QueryValue::Str("status_9999".into()))]);
    let v = run_schema(rules, Some(&qv)).await;
    assert_eq!(v.errors[0].0.code, WireFaultCode::NotInEnum);
}

#[tokio::test]
async fn one_of_empty_list_accepts_any_value() {
    // An empty `one_of` list is treated as "no constraint" — mirrors the
    // pre-existing `FieldRule::check_one_of` behaviour for `Some(vals) if
    // vals.is_empty()`. `OneOfSet::build` must return `None` here so
    // `SchemaValidator` falls back to the same no-op skip, not an
    // always-reject empty set.
    let rules = vec![one_of_rule("status", vec![])];
    let qv = fields_from(vec![("status", QueryValue::Str("anything".into()))]);
    let v = run_schema(rules, Some(&qv)).await;
    assert!(
        v.is_ok(),
        "empty one_of list must not reject: {:?}",
        v.errors
    );
}

#[tokio::test]
async fn full_schema_accept() {
    let rules = vec![
        rule(segs(&["email"]))
            .string()
            .max_len(255)
            .required()
            .build(),
        rule(segs(&["age"])).int().min(0).max(150).build(),
        rule(segs(&["address", "zip"])).string().len(5).build(),
    ];

    let mut addr = new_map();
    addr.insert("zip".to_string(), QueryValue::Str("12345".into()));

    let qv = fields_from(vec![
        ("email", QueryValue::Str("alice@example.com".into())),
        ("age", QueryValue::Int(30)),
        ("address", QueryValue::Map(addr)),
    ]);

    let v = run_schema(rules, Some(&qv)).await;
    assert!(v.is_ok());
}

// ── ③.2c: collect_defaults / transforms split ────────────────────────────────

#[test]
fn literal_default_appears_in_collect_defaults_not_transforms() {
    use shamir_query_types::filter::FilterValue;
    let rules = vec![rule(segs(&["role"]))
        .string()
        .default(FilterValue::String("guest".to_string()))
        .build()];
    let sv = SchemaValidator::new(rules);

    let defaults = sv.collect_defaults();
    let transforms = sv.collect_computed_defaults();

    assert_eq!(
        defaults.len(),
        1,
        "literal default must appear in collect_defaults"
    );
    assert_eq!(defaults[0].0, fid_path(&["role"]));
    assert_eq!(defaults[0].1, QueryValue::Str("guest".to_string()));
    assert!(
        transforms.is_empty(),
        "no expression defaults → transforms empty"
    );
}

#[test]
fn expression_default_appears_in_transforms_not_collect_defaults() {
    use crate::validator::TransformSpec;
    use shamir_query_types::filter::{FilterValue, FnCall};
    let expr = FilterValue::FnCall {
        call: FnCall::simple("strings/upper"),
    };
    let rules = vec![rule(segs(&["tag"])).string().default(expr.clone()).build()];
    let sv = SchemaValidator::new(rules);

    let defaults = sv.collect_defaults();
    let transforms = sv.collect_computed_defaults();

    assert!(
        defaults.is_empty(),
        "expression default must NOT appear in collect_defaults"
    );
    assert_eq!(
        transforms.len(),
        1,
        "expression default must appear in transforms"
    );
    assert_eq!(transforms[0].0, fid_path(&["tag"]));
    assert!(matches!(
        &transforms[0].1,
        TransformSpec::ComputedDefault(_)
    ));
}

#[test]
fn mixed_literal_and_expression_defaults_split_correctly() {
    use shamir_query_types::filter::{FilterValue, FnCall};
    let expr = FilterValue::FnCall {
        call: FnCall::simple("strings/upper"),
    };
    let rules = vec![
        rule(segs(&["role"]))
            .string()
            .default(FilterValue::String("guest".to_string()))
            .build(),
        rule(segs(&["tag"])).string().default(expr).build(),
    ];
    let sv = SchemaValidator::new(rules);

    let defaults = sv.collect_defaults();
    let transforms = sv.collect_computed_defaults();

    assert_eq!(defaults.len(), 1, "exactly one literal default");
    assert_eq!(
        transforms.len(),
        1,
        "exactly one expression default (transform)"
    );
}
