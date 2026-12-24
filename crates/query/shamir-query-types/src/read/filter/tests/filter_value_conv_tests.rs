//! Unit tests for `query_value_to_filter_value`, `filter_value_to_query_value`,
//! and the typed QueryValue lowering.
//!
//! Verifies:
//! - Literal variants convert directly (no lowering).
//! - `List` converts recursively.
//! - Exotic variants (`Map`, `Set`, `Dec`, `Big`) → `None` for the literal helper.
//! - Symmetric round-trip: `query_value_to_filter_value(filter_value_to_query_value(lit)) == lit`.
//! - `From<QueryValue> for FilterValue` uses the direct path for literals
//!   (no silent Null) and typed lowering for Map/expression defaults.

// `shamir_types::mpack!` expands to unqualified recursive `mpack!` calls.
use shamir_types::mpack;
use shamir_types::types::common::{new_map, TSet};
use shamir_types::types::value::QueryValue;

use crate::filter::filter_value::{filter_value_to_query_value, query_value_to_filter_value};
use crate::filter::FilterValue;
use crate::filter::{filter_enum::Filter, FieldId, IdPath};

#[test]
fn filter_value_numeric_wire_shapes_and_rejections() {
    // Canonical numeric shapes: Null is a bare 0; every other variant is a
    // one-entry map {tag: payload}.
    let cases: &[(&[u8], FilterValue)] = &[
        (&[0x00], FilterValue::Null),
        (&[0x81, 0x01, 0xc3], FilterValue::Bool(true)),
        (&[0x81, 0x02, 0x01], FilterValue::Int(1)),
        (&[0x81, 0x02, 0xff], FilterValue::Int(-1)),
        (
            &[
                0x81, 0x03, 0xcb, 0x3f, 0xf8, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            ],
            FilterValue::Float(1.5),
        ),
        (&[0x81, 0x05, 0xa1, b'a'], FilterValue::String("a".into())),
        (
            &[0x81, 0x04, 0xc4, 0x01, b'a'],
            FilterValue::Binary(vec![b'a']),
        ),
        (
            &[0x81, 0x06, 0x91, 0x81, 0x02, 0x01],
            FilterValue::Array(vec![FilterValue::Int(1)]),
        ),
    ];
    for (wire, expected) in cases {
        let decoded: FilterValue = rmp_serde::from_slice(wire).unwrap();
        assert_eq!(&decoded, expected);
        let encoded = rmp_serde::to_vec_named(expected).unwrap();
        assert_eq!(encoded, *wire, "direct numeric encode for {expected:?}");
        assert_eq!(
            rmp_serde::from_slice::<FilterValue>(&encoded).unwrap(),
            *expected
        );
    }
    assert!(rmp_serde::from_slice::<FilterValue>(&[0x80]).is_err());
    assert!(rmp_serde::from_slice::<FilterValue>(&[0xc1]).is_err());
}

#[test]
fn rv_types_18ac0cfc_filter_value_numeric_wire_parity() {
    // Magnitudes beyond the signed 64-bit range are no longer integers on
    // the filter wire: raw msgpack integers are invalid identifiers/shapes
    // on the numeric wire, and the decimal-string carrier is produced by the
    // typed QueryValue lowering (see
    // `fallible_conversion_preserves_numeric_and_set_wire_projection` below).
    let bytes = [0xcf, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff];
    let error = rmp_serde::from_slice::<FilterValue>(&bytes)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("EXTERNAL_ENUM_INVALID_IDENTIFIER"),
        "{error}"
    );
    let mut nested = vec![0x81, 0x06, 0x91];
    nested.extend_from_slice(&bytes);
    let error = rmp_serde::from_slice::<FilterValue>(&nested)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("EXTERNAL_ENUM_INVALID_IDENTIFIER"),
        "{error}"
    );
    // Even in-range integers travel as tagged numeric payloads, not raw scalars.
    let tagged_i64_max: &[u8] = &[
        0x81, 0x02, 0xcf, 0x7f, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff,
    ];
    assert_eq!(
        rmp_serde::from_slice::<FilterValue>(tagged_i64_max).unwrap(),
        FilterValue::Int(i64::MAX)
    );
    assert!(rmp_serde::from_slice::<FilterValue>(&rmp_serde::to_vec(&i64::MAX).unwrap()).is_err());
    let array: Vec<u64> = vec![1];
    assert!(rmp_serde::from_slice::<FilterValue>(&rmp_serde::to_vec(&array).unwrap()).is_err());
    let tagged_array: &[u8] = &[0x81, 0x06, 0x92, 0x81, 0x02, 0x01, 0x81, 0x05, 0xa1, b'x'];
    assert_eq!(
        rmp_serde::from_slice::<FilterValue>(tagged_array).unwrap(),
        FilterValue::Array(vec![
            FilterValue::Int(1),
            FilterValue::String("x".to_string())
        ])
    );
    let tagged_float: &[u8] = &[0x81, 0x03, 0xcb, 0x3f, 0xf8, 0, 0, 0, 0, 0, 0];
    let value: FilterValue = rmp_serde::from_slice(tagged_float).unwrap();
    match value {
        FilterValue::Float(decoded) => {
            assert_eq!(decoded.to_bits(), 1.5f64.to_bits())
        }
        other => panic!("expected Float, got {other:?}"),
    }
    let tagged_one: &[u8] = &[0x81, 0x02, 0x01];
    assert_eq!(
        rmp_serde::from_slice::<FilterValue>(tagged_one).unwrap(),
        FilterValue::Int(1)
    );
}

#[test]
fn qv_to_fv_null() {
    let result = query_value_to_filter_value(&QueryValue::Null);
    assert_eq!(result, Some(FilterValue::Null));
}

#[test]
fn qv_to_fv_bool_true() {
    assert_eq!(
        query_value_to_filter_value(&QueryValue::Bool(true)),
        Some(FilterValue::Bool(true))
    );
}

#[test]
fn qv_to_fv_bool_false() {
    assert_eq!(
        query_value_to_filter_value(&QueryValue::Bool(false)),
        Some(FilterValue::Bool(false))
    );
}

#[test]
fn qv_to_fv_int() {
    assert_eq!(
        query_value_to_filter_value(&QueryValue::Int(42)),
        Some(FilterValue::Int(42))
    );
    assert_eq!(
        query_value_to_filter_value(&QueryValue::Int(-999)),
        Some(FilterValue::Int(-999))
    );
}

#[test]
fn qv_to_fv_f64() {
    // Use 1.5 (exact in IEEE 754) to avoid clippy::approx_constant.
    let result = query_value_to_filter_value(&QueryValue::F64(1.5));
    match result {
        Some(FilterValue::Float(f)) => assert!((f - 1.5).abs() < 1e-10),
        other => panic!("expected Float, got {:?}", other),
    }
}

#[test]
fn qv_to_fv_str() {
    assert_eq!(
        query_value_to_filter_value(&QueryValue::Str("hello".to_string())),
        Some(FilterValue::String("hello".to_string()))
    );
}

#[test]
fn qv_to_fv_bin() {
    let bytes = vec![1u8, 2, 3];
    assert_eq!(
        query_value_to_filter_value(&QueryValue::Bin(bytes.clone())),
        Some(FilterValue::Binary(bytes))
    );
}

// ── recursive List conversion ────────────────────────────────────────────────

#[test]
fn qv_to_fv_list_recursive() {
    let qv = QueryValue::List(vec![
        QueryValue::Int(1),
        QueryValue::Str("x".to_string()),
        QueryValue::Bool(false),
    ]);
    let expected = FilterValue::Array(vec![
        FilterValue::Int(1),
        FilterValue::String("x".to_string()),
        FilterValue::Bool(false),
    ]);
    assert_eq!(query_value_to_filter_value(&qv), Some(expected));
}

#[test]
fn qv_to_fv_nested_list() {
    let inner = QueryValue::List(vec![QueryValue::Int(10), QueryValue::Int(20)]);
    let outer = QueryValue::List(vec![inner, QueryValue::Null]);
    let result = query_value_to_filter_value(&outer);
    let expected = FilterValue::Array(vec![
        FilterValue::Array(vec![FilterValue::Int(10), FilterValue::Int(20)]),
        FilterValue::Null,
    ]);
    assert_eq!(result, Some(expected));
}

// ── exotic variants → None ───────────────────────────────────────────────────

#[test]
fn qv_to_fv_map_returns_none() {
    let mut m = new_map();
    m.insert("$fn".to_string(), QueryValue::Str("now".to_string()));
    let qv = QueryValue::Map(m);
    // Map has no direct FilterValue equivalent → None (use typed lowering).
    assert!(query_value_to_filter_value(&qv).is_none());
}

#[test]
fn qv_to_fv_set_returns_none() {
    // Set has no direct FilterValue equivalent → None (typed lowering handles it).
    let qv = QueryValue::Set(TSet::default());
    assert!(query_value_to_filter_value(&qv).is_none());
}

// ── symmetric round-trip ─────────────────────────────────────────────────────

/// For every literal FilterValue, the round-trip
/// `qv_to_fv(fv_to_qv(fv)) == Some(fv)` must hold.
#[test]
fn round_trip_literals_symmetric() {
    let literals: Vec<FilterValue> = vec![
        FilterValue::Null,
        FilterValue::Bool(true),
        FilterValue::Bool(false),
        FilterValue::Int(0),
        FilterValue::Int(i64::MIN),
        FilterValue::Int(i64::MAX),
        FilterValue::Float(0.0),
        FilterValue::Float(-1.5),
        FilterValue::String(String::new()),
        FilterValue::String("round-trip".to_string()),
        FilterValue::Binary(vec![]),
        FilterValue::Binary(vec![0xde, 0xad, 0xbe, 0xef]),
        FilterValue::Array(vec![FilterValue::Int(1), FilterValue::Bool(false)]),
    ];

    for fv in &literals {
        let qv = filter_value_to_query_value(fv)
            .unwrap_or_else(|| panic!("filter_value_to_query_value returned None for {:?}", fv));
        let back = query_value_to_filter_value(&qv)
            .unwrap_or_else(|| panic!("query_value_to_filter_value returned None for {:?}", qv));
        assert_eq!(&back, fv, "round-trip failed for {:?}", fv);
    }
}

// ── QueryValue to FilterValue ────────────────────────────────────────

#[test]
fn from_qv_literal_is_direct_not_null() {
    let cases = vec![
        (QueryValue::Bool(true), FilterValue::Bool(true)),
        (QueryValue::Int(99), FilterValue::Int(99)),
        (
            QueryValue::Str("abc".to_string()),
            FilterValue::String("abc".to_string()),
        ),
        (QueryValue::Null, FilterValue::Null),
    ];
    for (qv, expected) in cases {
        let got = FilterValue::from(qv.clone());
        assert_eq!(got, expected, "{:?} gave a wrong result", qv);
    }
}

#[test]
#[should_panic(expected = "FilterValue::from(QueryValue)")]
fn an_ordinary_map_is_not_turned_into_null() {
    let mut map = shamir_types::types::common::new_map();
    map.insert("city".to_string(), QueryValue::Str("Riga".to_string()));
    let _ = FilterValue::from(QueryValue::Map(map));
}

#[test]
fn from_qv_list_converts_recursively() {
    let qv = QueryValue::List(vec![QueryValue::Int(5), QueryValue::Bool(true)]);
    let got = FilterValue::from(qv);
    assert_eq!(
        got,
        FilterValue::Array(vec![FilterValue::Int(5), FilterValue::Bool(true)])
    );
}

#[test]
fn fallible_conversion_preserves_numeric_and_set_wire_projection() {
    let big = QueryValue::Big(num_bigint::BigInt::from(u64::MAX));
    let decimal = QueryValue::Dec("123.4500".parse().unwrap());
    let mut set = TSet::default();
    set.insert(QueryValue::Int(7));
    set.insert(QueryValue::Str("x".to_owned()));
    let set = QueryValue::Set(set);
    assert_eq!(
        FilterValue::try_from_query_value_ref(&big).unwrap(),
        FilterValue::String(u64::MAX.to_string())
    );
    assert_eq!(
        FilterValue::try_from_query_value_ref(&decimal).unwrap(),
        FilterValue::String("123.4500".to_string())
    );
    assert_eq!(
        FilterValue::try_from_query_value_ref(&set).unwrap(),
        FilterValue::Array(vec![
            FilterValue::Int(7),
            FilterValue::String("x".to_string())
        ])
    );
    assert_eq!(
        FilterValue::try_from_query_value(QueryValue::Big(num_bigint::BigInt::from(u64::MAX)))
            .unwrap(),
        FilterValue::String(u64::MAX.to_string())
    );
}

#[test]
fn fallible_conversion_rejects_maps_even_inside_lists() {
    let unsupported = mpack!({
        "ordinary": 1
    });
    assert!(FilterValue::try_from_query_value(unsupported.clone()).is_err());
    assert!(FilterValue::try_from_query_value(QueryValue::List(vec![unsupported])).is_err());
    let conflicting = mpack!({
        "$query": "a",
        "$ref": "b"
    });
    assert!(FilterValue::try_from_query_value(conflicting.clone()).is_err());
    assert!(
        FilterValue::try_from_query_value(QueryValue::List(vec![QueryValue::List(vec![
            conflicting
        ])]))
        .is_err()
    );
    let valid = mpack!({
        "$query": "a"
    });
    assert!(FilterValue::try_from_query_value(valid).is_err());
}

/// Filter is numeric-only on every channel: direct serialization matches the
/// wire bytes, and legacy named MessagePack frames stay refused.
#[test]
fn filter_serializes_numerically_and_rejects_named_serde_forms() {
    let filter = Filter::IsNull {
        field: crate::read::FieldTarget::Source(
            IdPath::new(vec![FieldId::new(1).unwrap()]).unwrap(),
        ),
    };
    assert_eq!(
        rmp_serde::to_vec_named(&filter).unwrap(),
        crate::wire::codec::wire_encode(&filter).unwrap()
    );
    assert!(rmp_serde::from_slice::<Filter>(b"\x81\xa7is_null\x80").is_err());
}

/// Typed lowering accepts `$fn` (simple and complex) and `$expr` markers,
/// including nested list arguments, and refuses malformed shapes.
#[test]
fn typed_lowering_accepts_fn_and_expr_markers() {
    let simple = mpack!({ "$fn": "NOW" });
    assert_eq!(
        FilterValue::try_from_query_value(simple).unwrap(),
        FilterValue::FnCall {
            call: crate::filter::FnCall::simple("NOW")
        }
    );
    let complex = mpack!({
        "$fn": {"name": "COALESCE", "args": [1, "d"]}
    });
    assert_eq!(
        FilterValue::try_from_query_value(complex).unwrap(),
        FilterValue::FnCall {
            call: crate::filter::FnCall::complex(
                "COALESCE",
                vec![FilterValue::Int(1), FilterValue::String("d".into())]
            )
        }
    );
    let expr = mpack!({
        "$expr": {"op": "lower", "args": [{"$fn": "NOW"}]}
    });
    assert_eq!(
        FilterValue::try_from_query_value(expr).unwrap(),
        FilterValue::Expr {
            expr: crate::filter::FilterExpr::new(
                crate::filter::FilterExprOp::Lower,
                vec![FilterValue::FnCall {
                    call: crate::filter::FnCall::simple("NOW")
                }]
            )
        }
    );
    for (marker, key) in [
        (mpack!({"$fn": 42}), "invalid $fn"),
        (mpack!({"$fn": {"args": []}}), "invalid $fn"),
        (
            mpack!({"$fn": {"name": "NOW", "extra": 1}}),
            "unexpected key extra",
        ),
        (mpack!({"$expr": 42}), "invalid $expr"),
        (
            mpack!({"$expr": {"op": "bogus", "args": []}}),
            "invalid $expr",
        ),
    ] {
        let error = FilterValue::try_from_query_value(marker)
            .unwrap_err()
            .to_string();
        assert!(error.contains(key), "{error}");
    }
}

// ── #983 round 2: FilterValue::Binary misclassified as String on real wire
//    input (untagged-enum variant-order ambiguity) ──────────────────────────
//
// `FilterValue` is `#[serde(untagged)]`. Before the fix, `String` was
// declared BEFORE `Binary`; the stdlib `String` Deserialize impl silently
// accepts `visit_bytes`/`visit_byte_buf` as a fallback, so a genuine
// msgpack bin8/16/32 payload whose bytes happen to be valid UTF-8 (e.g.
// `[1, 2, 3]` — every byte <= 0x7F) was captured by the `String` arm and
// never reached `Binary` at all. Reordering `Binary` before `String` fixes
// this because untagged enums try variants in declaration order and take
// the first successful match.

/// The exact real-wire-bytes regression: bytes captured from a genuine JS
/// client encode of
/// `Query.from('t').where(filter.eq('blob', filter.bin([1,2,3]))).build()`
/// via `@msgpack/msgpack`'s `encode()` (re-verified this session with a
/// `node -e` one-liner using the same library — see brief
/// `docs/dev-artifacts/prompts/bugfix-983/04-fix-filtervalue-binary-string-ambiguity.md`
/// for the exact reproduction). The `value` field is unambiguously a
/// msgpack **bin8** marker (`c4 03 01 02 03`), never a string.
///
/// FAILS before the fix: decodes to `FilterValue::String("\u{1}\u{2}\u{3}")`
/// (because those 3 bytes happen to be valid UTF-8).
/// PASSES after the fix: decodes to `FilterValue::Binary(vec![1, 2, 3])`.
#[test]
fn real_wire_bytes_bin8_payload_decodes_as_binary_not_string() {
    // The captured bytes spell the retired named grammar
    // ({"op":"eq","field":19,"value":bin8}); under the numeric contract the
    // stimulus is refused outright. The Binary-vs-String classification is
    // preserved by the numeric `Eq` shape below.
    let hex = "83a26f70a26571a56669656c649113a576616c7565c403010203";
    let bytes: Vec<u8> = (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
        .collect();

    let error = crate::wire::codec::wire_decode::<Filter>(&bytes).unwrap_err();
    assert!(
        matches!(error, crate::wire::codec::StrictIdsError::InvalidIdentifier),
        "{error:?}"
    );

    // Numeric `Eq` with a bin8 value: {0:{0:[19],1:{4:bin8}}}.
    let numeric: Vec<u8> = vec![
        0x81, 0x00, 0x82, 0x00, 0x91, 0x13, 0x01, 0x81, 0x04, 0xc4, 0x03, 0x01, 0x02, 0x03,
    ];
    let filter: Filter =
        crate::wire::codec::wire_decode(&numeric).expect("numeric Eq filter bytes deserialize");

    match filter {
        Filter::Eq { field, value } => {
            assert_eq!(
                field,
                crate::read::FieldTarget::Source(
                    IdPath::new(vec![FieldId::new(19).unwrap()]).unwrap()
                )
            );
            assert_eq!(
                value,
                FilterValue::Binary(vec![1, 2, 3]),
                "expected Binary([1,2,3]); a String variant here means the \
                 untagged-enum ordering bug has regressed"
            );
        }
        other => panic!("expected Filter::Eq, got {other:?}"),
    }
}

/// Round-trip a `Filter::Eq` with a `Binary` value whose bytes are ALL in
/// the valid-UTF8 ASCII range (`[1, 2, 3]`) — the exact shape that used to
/// be misclassified as `String`. Must decode back as `Binary`.
#[test]
fn binary_value_all_ascii_range_round_trips_as_binary() {
    let f = Filter::Eq {
        field: crate::read::FieldTarget::Source(
            IdPath::new(vec![FieldId::new(19).unwrap()]).unwrap(),
        ),
        value: FilterValue::Binary(vec![1, 2, 3]),
    };
    let bytes = crate::wire::codec::wire_encode(&f).unwrap();
    let f2: Filter = crate::wire::codec::wire_decode(&bytes).unwrap();
    assert_eq!(f, f2);
    match f2 {
        Filter::Eq { value, .. } => assert_eq!(value, FilterValue::Binary(vec![1, 2, 3])),
        other => panic!("expected Filter::Eq, got {other:?}"),
    }
}

/// Round-trip a `Filter::Eq` with a `Binary` value containing invalid-UTF8
/// bytes — this direction already worked before the fix (invalid UTF-8
/// naturally falls through `String`'s Deserialize), but assert it explicitly
/// so the fix isn't accidentally UTF8-payload-specific in either direction.
#[test]
fn binary_value_invalid_utf8_round_trips_as_binary() {
    let f = Filter::Eq {
        field: crate::read::FieldTarget::Source(
            IdPath::new(vec![FieldId::new(19).unwrap()]).unwrap(),
        ),
        value: FilterValue::Binary(vec![0xDE, 0xAD, 0xBE, 0xEF]),
    };
    let bytes = crate::wire::codec::wire_encode(&f).unwrap();
    let f2: Filter = crate::wire::codec::wire_decode(&bytes).unwrap();
    assert_eq!(f, f2);
    match f2 {
        Filter::Eq { value, .. } => {
            assert_eq!(value, FilterValue::Binary(vec![0xDE, 0xAD, 0xBE, 0xEF]))
        }
        other => panic!("expected Filter::Eq, got {other:?}"),
    }
}

/// Direction-reversal check: a genuine `String` filter value must still
/// decode as `FilterValue::String` after the `Binary`/`String` reorder.
/// This holds because a real JS string always encodes as msgpack
/// str8/fixstr/str16/str32 — a distinct wire type from bin8/16/32 — and
/// `serde_bytes`'s `Deserialize` for `Vec<u8>` does NOT accept
/// `visit_str`/`visit_string` (unlike the reverse asymmetry that caused
/// this bug), so there is no new String-vs-Binary collision in this
/// direction.
#[test]
fn string_value_still_decodes_as_string_after_reorder() {
    let f = Filter::Eq {
        field: crate::read::FieldTarget::Source(
            IdPath::new(vec![FieldId::new(3).unwrap()]).unwrap(),
        ),
        value: FilterValue::String("hello".to_string()),
    };
    let bytes = crate::wire::codec::wire_encode(&f).unwrap();
    let f2: Filter = crate::wire::codec::wire_decode(&bytes).unwrap();
    assert_eq!(f, f2);
    match f2 {
        Filter::Eq { value, .. } => assert_eq!(value, FilterValue::String("hello".to_string())),
        other => panic!("expected Filter::Eq, got {other:?}"),
    }
}

/// A real JS ARRAY (not a `Uint8Array`) must still decode as
/// `FilterValue::Array`, not `Binary` — msgpack array markers and bin8/16/32
/// markers are structurally distinct wire types, so this collision is
/// expected to be a non-issue, but verify it explicitly per the brief's
/// due-diligence requirement rather than assuming.
#[test]
fn array_value_still_decodes_as_array_not_binary() {
    let f = Filter::Eq {
        field: crate::read::FieldTarget::Source(
            IdPath::new(vec![FieldId::new(20).unwrap()]).unwrap(),
        ),
        value: FilterValue::Array(vec![
            FilterValue::Int(1),
            FilterValue::Int(2),
            FilterValue::Int(3),
        ]),
    };
    let bytes = crate::wire::codec::wire_encode(&f).unwrap();
    let f2: Filter = crate::wire::codec::wire_decode(&bytes).unwrap();
    assert_eq!(f, f2);
    match f2 {
        Filter::Eq { value, .. } => assert_eq!(
            value,
            FilterValue::Array(vec![
                FilterValue::Int(1),
                FilterValue::Int(2),
                FilterValue::Int(3)
            ])
        ),
        other => panic!("expected Filter::Eq, got {other:?}"),
    }
}

#[test]
fn rv_types_18ac0cfc_oversized_array_element_is_refused() {
    // Raw oversized integers are refused by the numeric decoder as invalid
    // identifiers; the tagged carrier form stays exact.
    let mut bytes = vec![0x81, 0x06, 0x91];
    bytes.extend_from_slice(&[0xcf, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff]);
    let error = rmp_serde::from_slice::<FilterValue>(&bytes)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("EXTERNAL_ENUM_INVALID_IDENTIFIER"),
        "{error}"
    );
}
