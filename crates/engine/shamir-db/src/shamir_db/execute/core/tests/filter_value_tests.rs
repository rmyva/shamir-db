//! Unit tests for `Call` parameter resolution ([`CallInputs`]) and the schema
//! catalogue codec.

use crate::query::admin::{CompareDto, ConstraintsDto, FieldRuleDto};
use crate::query::batch::{BatchError, CallInputs};
use crate::query::FilterValue;
use crate::shamir_db::execute::function_invoker::function_refusal_code;
use crate::shamir_db::execute::schema_codec::{
    dto_list_from_catalogue, rules_to_rewrite, serialise_rules,
};
use crate::types::common::TMap;
use shamir_funclib::scalar_resolver::ScalarResolver;
use shamir_query_types::filter::{FilterExpr, FilterExprOp, FnCall};
use shamir_query_types::read::query_result::{QueryResult, QueryResultValue};
use shamir_query_types::read::{
    BindingSlot, FieldId, FieldTarget, IdPath, NavStep, OpSlot, QueryRecord, RefStep,
};
use shamir_query_types::write::{DVal, InsertedRecord};
use shamir_types::types::value::QueryValue;

#[test]
fn malformed_foreign_key_actions_do_not_round_trip() {
    let interner = shamir_types::core::interner::Interner::new();
    for field in ["on_delete", "on_update"] {
        for bad in [QueryValue::Str("unknown".into()), QueryValue::Int(1)] {
            let mut fk = crate::types::common::new_map();
            fk.insert("ref_table".into(), QueryValue::Str("parents".into()));
            fk.insert("ref_field".into(), QueryValue::Str("id".into()));
            fk.insert(field.into(), bad);
            let mut rule = crate::types::common::new_map();
            rule.insert("foreign_key".into(), QueryValue::Map(fk));
            let schema = QueryValue::List(vec![QueryValue::Map(rule)]);
            assert!(
                crate::shamir_db::execute::schema_codec::dto_list_from_catalogue(
                    &schema, &interner
                )
                .is_err()
            );
        }
    }
}

// ── Call parameters: values ──────────────────────────────────────────────────

fn resolve(value: FilterValue, refs: &TMap<OpSlot, QueryResult>) -> Result<QueryValue, BatchError> {
    let interner = shamir_types::core::interner::Interner::new();
    let params = TMap::default();
    let inputs = CallInputs::new("call", refs, &params, ScalarResolver::builtins_only());
    inputs
        .resolve(&[value], &interner)
        .map(|mut values| values.remove(0))
}

fn inserted_refs(interner_field: &str) -> TMap<OpSlot, QueryResult> {
    let mut fields = crate::types::common::new_map();
    fields.insert(interner_field.to_string(), QueryValue::Int(1));
    let mut refs: TMap<OpSlot, QueryResult> = TMap::default();
    refs.insert(
        OpSlot(1),
        QueryResult::records_only(vec![QueryRecord::Inserted(InsertedRecord {
            id: None,
            fields: QueryValue::Map(fields),
        })]),
    );
    refs
}

#[test]
fn literals_and_arrays_resolve_unchanged() {
    let refs = TMap::default();
    let value = FilterValue::Array(vec![FilterValue::Int(1), FilterValue::String("hi".into())]);
    assert_eq!(
        resolve(value, &refs).expect("literals"),
        QueryValue::List(vec![QueryValue::Int(1), QueryValue::Str("hi".into())])
    );
}

#[test]
fn query_ref_resolves_value_from_resolved_refs() {
    // A Call result lives in `value` (value-first rule).
    let mut refs: TMap<OpSlot, QueryResult> = TMap::default();
    refs.insert(
        OpSlot(1),
        QueryResult::with_value(QueryResultValue::Call(DVal::Int(42))),
    );
    let value = resolve(FilterValue::query_ref(OpSlot(1)), &refs).expect("call value");
    assert_eq!(value, QueryValue::Int(42));
}

#[test]
fn whole_inserted_rows_keep_their_field_maps() {
    let refs = inserted_refs("name");
    let mut row = crate::types::common::new_map();
    row.insert("name".to_string(), QueryValue::Int(1));
    assert_eq!(
        resolve(FilterValue::query_ref(OpSlot(1)), &refs).expect("inserted rows"),
        QueryValue::List(vec![QueryValue::Map(row)])
    );
}

/// A column leaves out the row without the field; one missing value is null.
#[test]
fn a_field_a_row_lacks_is_absent_not_an_error() {
    let email = FieldId::new(7).expect("nonzero field id");
    let mut with_email = TMap::default();
    with_email.insert(email, DVal::Int(1));
    let mut refs: TMap<OpSlot, QueryResult> = TMap::default();
    refs.insert(
        OpSlot(1),
        QueryResult::with_value(QueryResultValue::Call(DVal::Array(vec![
            DVal::Map(with_email),
            DVal::Map(TMap::default()),
        ]))),
    );
    let at = |step| FilterValue::QueryRef {
        reference: RefStep {
            op: OpSlot(1),
            steps: vec![step, NavStep::Field(email)],
        },
    };
    assert_eq!(
        resolve(at(NavStep::All), &refs).expect("column"),
        QueryValue::List(vec![QueryValue::Int(1)])
    );
    assert_eq!(
        resolve(at(NavStep::Index(1)), &refs).expect("absent field"),
        QueryValue::Null
    );
}

// ── Call parameters: refusals ────────────────────────────────────────────────

fn test_field_target() -> FieldTarget {
    FieldTarget::Source(
        IdPath::new(vec![FieldId::new(11).expect("nonzero field id")]).expect("nonempty path"),
    )
}

#[test]
fn a_query_ref_to_no_result_is_an_error() {
    let refs = TMap::default();
    assert!(resolve(FilterValue::query_ref(OpSlot(9)), &refs).is_err());
}

#[test]
fn an_unbound_param_is_a_coded_error() {
    let refs = TMap::default();
    let value = FilterValue::Param {
        slot: BindingSlot(3),
    };
    let error = resolve(value, &refs).expect_err("unbound");
    assert_eq!(error.code(), Some("unbound_param"));
}

#[test]
fn a_field_ref_is_an_error_even_inside_an_array() {
    let refs = TMap::default();
    let field = FilterValue::field_ref(test_field_target());
    assert!(resolve(field.clone(), &refs).is_err());
    assert!(resolve(FilterValue::Array(vec![FilterValue::Int(1), field]), &refs).is_err());
}

#[test]
fn an_unknown_function_is_an_error() {
    let refs = TMap::default();
    let value = FilterValue::FnCall {
        call: FnCall::simple("no_such/function"),
    };
    assert!(resolve(value, &refs).is_err());
}

// ── catalogue default round-trip (named marker maps) ─────────────────────────

#[test]
fn expression_default_round_trips_through_catalogue() {
    let interner = shamir_types::core::interner::Interner::new();

    let marker = |name: &str, body: QueryValue| {
        let mut m = crate::types::common::new_map();
        m.insert(name.to_string(), body);
        QueryValue::Map(m)
    };

    let cases: Vec<(FilterValue, QueryValue)> = vec![
        // FnCall::Simple → {"$fn": "NOW"}
        (
            FilterValue::FnCall {
                call: FnCall::simple("NOW"),
            },
            marker("$fn", QueryValue::Str("NOW".into())),
        ),
        // FnCall::Complex → {"$fn": {"name": ..., "args": [...]}}
        (
            FilterValue::FnCall {
                call: FnCall::Complex {
                    name: "COALESCE".into(),
                    args: vec![FilterValue::String("x".into())],
                },
            },
            marker(
                "$fn",
                QueryValue::Map({
                    let mut m = crate::types::common::new_map();
                    m.insert("name".to_string(), QueryValue::Str("COALESCE".into()));
                    m.insert(
                        "args".to_string(),
                        QueryValue::List(vec![QueryValue::Str("x".into())]),
                    );
                    m
                }),
            ),
        ),
        // Expr → {"$expr": {"op": ..., "args": [...]}}
        (
            FilterValue::Expr {
                expr: FilterExpr::new(
                    FilterExprOp::Lower,
                    vec![FilterValue::String("NAME".into())],
                ),
            },
            marker(
                "$expr",
                QueryValue::Map({
                    let mut m = crate::types::common::new_map();
                    m.insert("op".to_string(), QueryValue::Str("lower".into()));
                    m.insert(
                        "args".to_string(),
                        QueryValue::List(vec![QueryValue::Str("NAME".into())]),
                    );
                    m
                }),
            ),
        ),
    ];

    for (fv, expected_qv) in cases {
        let rule = FieldRuleDto {
            path: IdPath::new(vec![FieldId::new(1).expect("nonzero field id")])
                .expect("nonempty path"),
            r#type: "string".into(),
            constraints: ConstraintsDto {
                default: Some(fv.clone()),
                ..Default::default()
            },
            keyset_safe: false,
        };
        let catalogue = serialise_rules(&[rule], &interner).expect("serialise rules");
        // The persisted catalogue form must be the historical named marker map.
        let QueryValue::List(items) = &catalogue else {
            panic!("catalogue schema must be a List");
        };
        let QueryValue::Map(item) = &items[0] else {
            panic!("catalogue rule must be a Map");
        };
        assert_eq!(item.get("default"), Some(&expected_qv));
        // The default survives the read path as the same typed FilterValue.
        let back = dto_list_from_catalogue(&catalogue, &interner).expect("parse back");
        assert_eq!(back[0].constraints.default, Some(fv));
    }
}

// ── catalogue literals: stored as sent, or refused ──────────────────────────

fn published(interner: &shamir_types::core::interner::Interner, name: &str) -> FieldId {
    let key = interner.touch_ind(name).expect("intern").into_key();
    FieldId::new(key.id()).expect("nonzero field id")
}

fn rule_on(field: FieldId, constraints: ConstraintsDto) -> FieldRuleDto {
    FieldRuleDto {
        path: IdPath::new(vec![field]).expect("nonempty path"),
        r#type: "any".into(),
        constraints,
        keyset_safe: false,
    }
}

#[test]
fn one_of_members_round_trip_as_sent() {
    let interner = shamir_types::core::interner::Interner::new();
    let (path, a, b) = (
        published(&interner, "x"),
        published(&interner, "a"),
        published(&interner, "b"),
    );
    let mut inner = TMap::default();
    inner.insert(b, DVal::Float(2.0));
    let mut map = TMap::default();
    map.insert(a, DVal::Array(vec![DVal::Map(inner), DVal::Null]));
    let members = vec![
        DVal::Map(map),
        DVal::Uint(u64::MAX),
        DVal::Binary(vec![0, 1]),
        DVal::Float(1.0),
        DVal::Int(1),
    ];
    let rules = [rule_on(
        path,
        ConstraintsDto {
            one_of: Some(members),
            ..Default::default()
        },
    )];

    let catalogue = serialise_rules(&rules, &interner).expect("serialise rules");
    let back = dto_list_from_catalogue(&catalogue, &interner).expect("parse back");

    assert_eq!(back, rules);
}

#[test]
fn literals_without_a_catalogue_form_are_refused() {
    let interner = shamir_types::core::interner::Interner::new();
    let path = published(&interner, "x");
    let unknown = FieldId::new(9_999).expect("nonzero field id");
    let mut map = TMap::default();
    map.insert(unknown, DVal::Int(1));
    let reference = FilterValue::FieldRef {
        path: FieldTarget::Source(IdPath::new(vec![path]).expect("nonempty path")),
    };
    let cases = [
        ConstraintsDto {
            one_of: Some(vec![DVal::Map(map)]),
            ..Default::default()
        },
        ConstraintsDto {
            default: Some(FilterValue::FnCall {
                call: FnCall::Complex {
                    name: "COALESCE".into(),
                    args: vec![reference.clone()],
                },
            }),
            ..Default::default()
        },
        ConstraintsDto {
            default: Some(FilterValue::Array(vec![reference])),
            ..Default::default()
        },
        ConstraintsDto {
            compare: Some(CompareDto {
                other: IdPath::new(vec![path, unknown]).expect("nonempty path"),
                op: "<".into(),
            }),
            ..Default::default()
        },
    ];
    for constraints in cases {
        let rules = [rule_on(path, constraints)];
        assert!(
            serialise_rules(&rules, &interner).is_err(),
            "stored something else for {rules:?}"
        );
    }
}

/// A map stored by name, before field ids, with a name the dictionary lacks.
#[test]
fn a_mutation_keeps_a_member_map_with_an_unregistered_name() {
    let interner = shamir_types::core::interner::Interner::new();
    let path = published(&interner, "x");
    let mut member = crate::types::common::new_map();
    member.insert("legacy_name".to_string(), QueryValue::Int(1));
    let mut rule = crate::types::common::new_map();
    rule.insert(
        "path".to_string(),
        QueryValue::List(vec![QueryValue::Int(path.get() as i64)]),
    );
    rule.insert("type".to_string(), QueryValue::Str("map".into()));
    rule.insert(
        "one_of".to_string(),
        QueryValue::List(vec![QueryValue::Map(member)]),
    );
    let stored = QueryValue::List(vec![QueryValue::Map(rule)]);

    assert!(dto_list_from_catalogue(&stored, &interner).is_err());
    let rules = rules_to_rewrite(Some(&stored), &interner).expect("names registered");

    let rewritten = serialise_rules(&rules, &interner).expect("serialise rules");
    assert_eq!(rewritten, stored);
}

#[test]
fn an_inner_dictionary_fence_does_not_alias_the_outer_fence() {
    assert_eq!(
        function_refusal_code(Some("dictionary_mismatch")).as_deref(),
        Some("invalid_request")
    );
    assert_eq!(
        function_refusal_code(Some("access_denied")).as_deref(),
        Some("access_denied")
    );
    assert_eq!(function_refusal_code(None), None);
}
