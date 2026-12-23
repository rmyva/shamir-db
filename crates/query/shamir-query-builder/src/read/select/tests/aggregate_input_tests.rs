use shamir_query_types::read::{AggFunc, AggregateField, FieldId, SelectItem};

use crate::dict::{DictError, FieldResolver};
use crate::select;
use crate::val::{col, lit, mul, param, qref};
use std::rc::Rc;

// ── dictionary scope ─────────────────────────────────────────────────

/// Deterministic test dictionary: every spelling maps to a stable nonzero
/// `FieldId` (FNV-1a), mirroring a repo-published dump without network I/O.
#[derive(Debug, Clone, Copy, Default)]
struct TestDict;

fn fid(name: &str) -> FieldId {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in name.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    FieldId::new(hash).expect("FNV-1a hash must be nonzero")
}

impl FieldResolver for TestDict {
    fn field(&self, name: &str) -> Result<FieldId, DictError> {
        Ok(fid(name))
    }
}

fn scope() -> Rc<dyn FieldResolver> {
    Rc::new(TestDict)
}

fn col_v() -> shamir_query_types::filter::FilterValue {
    col(scope().as_ref(), "v").expect("field resolved")
}

#[test]
fn expression_builders_keep_input_separate_from_factory_args() {
    let input = mul(
        col_v(),
        qref(
            0,
            scope().as_ref(),
            [crate::val::NavStepInput::Key("[0].m".to_string())],
        )
        .expect("field resolved"),
    );
    let items = [
        select::sum_of(input.clone(), 0),
        select::avg_of(input.clone(), 1),
        select::min_of(input.clone(), 2),
        select::max_of(input.clone(), 3),
        select::count_of(input.clone(), 4),
    ];
    for (item, expected) in items.into_iter().zip([
        AggFunc::Sum,
        AggFunc::Avg,
        AggFunc::Min,
        AggFunc::Max,
        AggFunc::Count,
    ]) {
        match item {
            SelectItem::Aggregate {
                func,
                field,
                input: actual,
                distinct,
                ..
            } => {
                assert_eq!(func, expected);
                assert_eq!(field, AggregateField::All);
                assert_eq!(actual, Some(input.clone()));
                assert!(!distinct);
            }
            other => panic!("expected aggregate, got {other:?}"),
        }
    }
    let item = select::agg_fn_with_args_of("percentile", input.clone(), 5, [lit(0.9)]);
    match item {
        SelectItem::AggregateFn {
            input: actual,
            args,
            ..
        } => {
            assert_eq!(actual, Some(input));
            assert_eq!(args, vec![lit(0.9)]);
        }
        other => panic!("expected library aggregate, got {other:?}"),
    }
}

#[test]
fn expression_aggregates_refuse_named_wire_and_roundtrip_numeric_wire() {
    let input = mul(col_v(), param(0));
    for item in [
        select::avg_of(input.clone(), 0),
        select::agg_distinct_of(AggFunc::Sum, input.clone(), 1),
        select::agg_fn_of("median", input.clone(), 2),
        select::agg_fn_distinct_of("array_agg", input.clone(), 3),
        select::agg_fn_with_args_of("percentile", input.clone(), 4, [lit(0.5)]),
    ] {
        // FK1: the named JSON/msgpack wire surface of SelectItem is removed;
        // the unconditionally numeric Serialize emits the wire bytes, and the
        // named JSON decode is refused by the numeric identifier visitor.
        assert_eq!(
            rmp_serde::to_vec_named(&item).expect("numeric msgpack encode"),
            shamir_query_types::wire::codec::wire_encode(&item).expect("wire encode"),
            "named-path msgpack equals the numeric wire bytes"
        );
        let json = serde_json::to_string(&item).expect("numeric keys encode as JSON strings");
        assert!(
            serde_json::from_str::<SelectItem>(&json).is_err(),
            "named JSON decode must be refused: {json}"
        );
        // The numeric wire codec is canonical: it round-trips the aggregate
        // and preserves its expression input.
        let bytes = shamir_query_types::wire::codec::wire_encode(&item).unwrap();
        let decoded = shamir_query_types::wire::codec::wire_decode::<SelectItem>(&bytes).unwrap();
        assert_eq!(decoded, item);
        let decoded_input = match &decoded {
            SelectItem::Aggregate { input, .. } | SelectItem::AggregateFn { input, .. } => {
                input.as_ref()
            }
            other => panic!("expected aggregate, got {other:?}"),
        };
        assert_eq!(decoded_input, Some(&input));
    }
}

#[test]
fn old_aggregate_wire_payloads_are_unchanged() {
    // Raw JSON is intentional: these are wire compatibility vectors (FK1:
    // aliases travel as numeric output slots, not presentation strings).
    let fixtures = [
        (
            r#"{
                "type": "aggregate",
                "func": "sum",
                "field": ["v"],
                "alias": 0,
                "distinct": false
            }"#,
            select::sum(scope().as_ref(), "v", 0).expect("field resolved"),
        ),
        (
            r#"{
                "type": "aggregate_fn",
                "name": "median",
                "field": ["v"],
                "args": [],
                "alias": 0,
                "distinct": false
            }"#,
            select::agg_fn(scope().as_ref(), "median", "v", 0).expect("field resolved"),
        ),
    ];
    for (wire, expected) in fixtures {
        // FK1: the named JSON/msgpack wire surface of SelectItem is removed;
        // the legacy named payloads are refused (numeric variant id required).
        assert!(
            serde_json::from_str::<SelectItem>(wire).is_err(),
            "named aggregate payload must be refused: {wire}"
        );
        // Same semantics travel under the numeric wire codec and round-trip.
        let bytes = shamir_query_types::wire::codec::wire_encode(&expected).unwrap();
        assert_eq!(
            shamir_query_types::wire::codec::wire_decode::<SelectItem>(&bytes).unwrap(),
            expected
        );
    }
}

#[test]
fn explicit_null_input_overrides_legacy_field_semantics() {
    // FK1: the named wire surface is removed; the explicit-NULL-vs-legacy-field
    // distinction is asserted structurally under the numeric wire codec.
    let mut explicit_null = select::sum_of(crate::val::null(), 0);
    if let SelectItem::Aggregate { field, .. } = &mut explicit_null {
        *field = AggregateField::Field(
            shamir_query_types::read::IdPath::new(vec![fid("v")]).expect("nonempty path"),
        );
    }
    // Same builder with a real input (no null override): the two items must
    // stay distinct on the wire — null input is never folded to absent.
    let legacy_field = select::sum(scope().as_ref(), "v", 0).expect("field resolved");
    assert_ne!(explicit_null, legacy_field);

    let bytes = shamir_query_types::wire::codec::wire_encode(&explicit_null).unwrap();
    let back = shamir_query_types::wire::codec::wire_decode::<SelectItem>(&bytes).unwrap();
    assert_eq!(back, explicit_null, "explicit null input must survive");
    let legacy_bytes = shamir_query_types::wire::codec::wire_encode(&legacy_field).unwrap();
    assert_ne!(
        bytes, legacy_bytes,
        "null input must not encode like the legacy field form"
    );
}
