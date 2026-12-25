//! Three numbers drawn from the input go through every comparison path: the
//! filter evaluator, the bytes pre-filter, `IN`, MIN/MAX, ORDER BY and the
//! canonical index key.
//!
//! A float against a decimal is left out: that pair is compared by different
//! rules on different paths (see `docs/dev-artifacts/design/fuzzing.md`).

use std::cmp::Ordering;

use bytes::Bytes;
use num_bigint::BigInt;
use rust_decimal::Decimal;
use shamir_engine_query::query::filter::{
    compare_values, compile_filter, Filter, FilterContext, FilterValue,
};
use shamir_engine_query::query::read::{
    apply_aggregate_all, apply_order_by_qv, AggFunc, AggregateField, OrderBy, QueryResult, Select,
    SelectItem,
};
use shamir_funclib::scalar_resolver::ScalarResolver;
use shamir_index_core::model::identity::canonical::{
    encode_inner_value_into, encode_scalar_ref_into,
};
use shamir_query_types::read::{FieldId, FieldTarget, IdPath, OpSlot, OutputSlot};
use shamir_types::core::interner::{Interner, InternerKey};
use shamir_types::record_view::ScalarRef;
use shamir_types::types::common::{new_map, new_map_wc, TMap};
use shamir_types::types::record_id::RecordId;
use shamir_types::types::value::{InnerValue, QueryValue, Value};

/// Integers where an `f64` or `i64` cast loses something.
const EDGES: [i64; 8] = [
    0,
    1 << 24,
    1 << 53,
    -(1 << 53),
    i64::MAX,
    i64::MIN,
    1 << 62,
    u32::MAX as i64,
];

struct Input<'a>(&'a [u8]);

impl Input<'_> {
    /// The next `N` bytes, zeros past the end.
    fn take<const N: usize>(&mut self) -> [u8; N] {
        let mut out = [0u8; N];
        let used = self.0.len().min(N);
        out[..used].copy_from_slice(&self.0[..used]);
        self.0 = &self.0[used..];
        out
    }

    /// A number of any kind the engine compares.
    fn number(&mut self) -> QueryValue {
        let [tag] = self.take::<1>();
        match tag % 7 {
            0 => QueryValue::Int(i64::from_le_bytes(self.take())),
            1 => QueryValue::F64(f64::from_bits(u64::from_le_bytes(self.take()))),
            2 => QueryValue::Int(self.edge()),
            3 => {
                let edge = self.edge() as f64;
                let [step] = self.take::<1>();
                QueryValue::F64(match step % 4 {
                    0 => edge,
                    1 => edge + 0.5,
                    2 => f64::from_bits(edge.to_bits().wrapping_add(1)),
                    _ => -edge,
                })
            }
            4 => QueryValue::Big(BigInt::from(u64::from_le_bytes(self.take()) | 1 << 63)),
            5 => {
                let wide = i128::from_le_bytes(self.take());
                let [shift] = self.take::<1>();
                QueryValue::Big(BigInt::from(wide) << usize::from(shift % 64))
            }
            _ => {
                let mut mantissa = [0u8; 16];
                mantissa[..12].copy_from_slice(&self.take::<12>());
                let [scale] = self.take::<1>();
                let mantissa = i128::from_le_bytes(mantissa);
                let mantissa = if scale & 0x80 != 0 {
                    -mantissa
                } else {
                    mantissa
                };
                QueryValue::Dec(Decimal::from_i128_with_scale(
                    mantissa,
                    u32::from(scale & 0x7f) % 29,
                ))
            }
        }
    }

    /// An edge integer moved by a small step.
    fn edge(&mut self) -> i64 {
        let [which, step] = self.take::<2>();
        EDGES[usize::from(which) % EDGES.len()].wrapping_add(i64::from(step as i8))
    }
}

fn is_nan(v: &QueryValue) -> bool {
    matches!(v, QueryValue::F64(f) if f.is_nan())
}

fn float_and_decimal(values: &[&QueryValue]) -> bool {
    values.iter().any(|v| matches!(v, QueryValue::F64(_)))
        && values.iter().any(|v| matches!(v, QueryValue::Dec(_)))
}

fn inner(v: &QueryValue) -> InnerValue {
    match v {
        QueryValue::Int(i) => InnerValue::Int(*i),
        QueryValue::F64(f) => InnerValue::F64(*f),
        QueryValue::Dec(d) => InnerValue::Dec(*d),
        QueryValue::Big(b) => InnerValue::Big(b.clone()),
        other => unreachable!("not a generated number: {other:?}"),
    }
}

/// Comparison is total on numbers without NaN, antisymmetric and transitive.
fn check_order(values: &[QueryValue; 3]) {
    for a in values {
        for b in values {
            if float_and_decimal(&[a, b]) {
                continue;
            }
            let ab = compare_values(a, b);
            assert_eq!(ab.is_none(), is_nan(a) || is_nan(b), "{a:?} vs {b:?}");
            assert_eq!(ab, compare_values(b, a).map(Ordering::reverse));
            assert_eq!(ab, compare_values(&inner(a), &inner(b)));
        }
    }
    if float_and_decimal(&[&values[0], &values[1], &values[2]]) || values.iter().any(is_nan) {
        return;
    }
    let le = |a: &QueryValue, b: &QueryValue| compare_values(a, b) != Some(Ordering::Greater);
    for a in values {
        for b in values {
            for c in values {
                if le(a, b) && le(b, c) {
                    assert!(le(a, c), "not transitive: {a:?} {b:?} {c:?}");
                }
            }
        }
    }
}

/// Two numbers share an index key exactly when they compare equal.
fn check_index_key(values: &[QueryValue; 3]) {
    let keys: Vec<Option<Vec<u8>>> = values
        .iter()
        .map(|v| {
            let mut key = Vec::new();
            let encoded = encode_inner_value_into(&inner(v), &mut key);
            assert_eq!(encoded.is_err(), is_nan(v), "index key of {v:?}");
            let scalar = match v {
                QueryValue::Int(i) => Some(ScalarRef::Int(*i)),
                QueryValue::F64(f) => Some(ScalarRef::F64(*f)),
                _ => None,
            };
            if let Some(scalar) = scalar {
                let mut written = Vec::new();
                let same = encode_scalar_ref_into(&scalar, &mut written);
                assert_eq!(same, encoded, "write and lookup encoders differ: {v:?}");
                if same.is_ok() {
                    assert_eq!(written, key, "write and lookup keys differ: {v:?}");
                }
            }
            encoded.ok().map(|()| key)
        })
        .collect();
    for (a, key_a) in values.iter().zip(&keys) {
        for (b, key_b) in values.iter().zip(&keys) {
            if float_and_decimal(&[a, b]) || key_a.is_none() || key_b.is_none() {
                continue;
            }
            assert_eq!(
                compare_values(a, b) == Some(Ordering::Equal),
                key_a == key_b,
                "comparison and index key disagree: {a:?} {b:?}"
            );
        }
    }
}

fn row(v: &QueryValue) -> QueryValue {
    let mut map = new_map_wc(1);
    map.insert("v".to_string(), v.clone());
    Value::Map(map)
}

fn stored_bytes(key: &InternerKey, v: &QueryValue) -> Bytes {
    let mut map = new_map_wc(1);
    map.insert(key.clone(), inner(v));
    InnerValue::Map(map).to_bytes().expect("a record encodes")
}

/// ORDER BY puts three numbers in the order comparison gives.
fn check_order_by(interner: &Interner, path: &IdPath, values: &[QueryValue; 3]) {
    if float_and_decimal(&[&values[0], &values[1], &values[2]]) || values.iter().any(is_nan) {
        return;
    }
    let mut rows: Vec<QueryValue> = values.iter().map(row).collect();
    let order = OrderBy::asc(FieldTarget::Source(path.clone()));
    let slots: TMap<u64, String> = new_map();
    apply_order_by_qv(&mut rows, &order, interner, &slots);
    for pair in rows.windows(2) {
        assert_ne!(
            compare_values(&pair[0]["v"], &pair[1]["v"]),
            Some(Ordering::Greater),
            "ORDER BY disagrees with comparison: {values:?}"
        );
    }
}

/// A stored number against a literal, through the evaluator, the bytes
/// pre-filter and `IN`.
fn check_filters(
    interner: &Interner,
    key: &InternerKey,
    path: &IdPath,
    stored: &QueryValue,
    literal: &QueryValue,
) {
    let value = match literal {
        QueryValue::Int(i) => FilterValue::Int(*i),
        QueryValue::F64(f) => FilterValue::Float(*f),
        _ => return,
    };
    // A stored integer beyond u64 or a decimal is text in the stored bytes.
    let bytes_readable = match stored {
        QueryValue::Int(_) | QueryValue::F64(_) => true,
        QueryValue::Big(b) => u64::try_from(b).is_ok(),
        _ => return,
    };
    let mut map = new_map_wc(1);
    map.insert(key.clone(), inner(stored));
    let record = InnerValue::Map(map);
    let refs: TMap<OpSlot, QueryResult> = new_map();
    let ctx = FilterContext::new(interner, &refs);
    let order = compare_values(stored, literal);
    let equal = order == Some(Ordering::Equal);
    let field = || FieldTarget::Source(path.clone());
    let cases = [
        (
            Filter::Eq {
                field: field(),
                value: value.clone(),
            },
            equal,
        ),
        (
            Filter::Lt {
                field: field(),
                value: value.clone(),
            },
            order == Some(Ordering::Less),
        ),
        (
            Filter::Gt {
                field: field(),
                value: value.clone(),
            },
            order == Some(Ordering::Greater),
        ),
        (
            Filter::In {
                field: field(),
                values: vec![value],
            },
            equal,
        ),
    ];
    let bytes = record.to_bytes().expect("a record encodes");
    for (filter, expected) in cases {
        let compiled = compile_filter(&filter, interner);
        assert_eq!(
            compiled.matches(&record, &ctx),
            expected,
            "evaluator: {stored:?} {filter:?}"
        );
        if bytes_readable {
            if let Some(got) = compiled.matches_msgpack_bytes(&bytes) {
                assert_eq!(got, expected, "bytes pre-filter: {stored:?} {filter:?}");
            }
        }
    }
}

fn aggregate(func: AggFunc, field: &IdPath, slot: u64) -> SelectItem {
    SelectItem::Aggregate {
        func,
        field: AggregateField::Field(field.clone()),
        input: None,
        alias: OutputSlot(slot),
        distinct: false,
    }
}

/// MIN and MAX of two rows are the smaller and the larger one.
fn check_min_max(
    interner: &Interner,
    key: &InternerKey,
    path: &IdPath,
    a: &QueryValue,
    b: &QueryValue,
) {
    let plain = |v: &QueryValue| matches!(v, QueryValue::Int(_) | QueryValue::F64(_));
    if !plain(a) || !plain(b) || is_nan(a) || is_nan(b) {
        return;
    }
    let records = [
        (RecordId::new(), stored_bytes(key, a)),
        (RecordId::new(), stored_bytes(key, b)),
    ];
    let select = Select {
        items: vec![
            aggregate(AggFunc::Min, path, 0),
            aggregate(AggFunc::Max, path, 1),
        ],
        distinct: false,
    };
    let out = apply_aggregate_all(&records, &select, interner, ScalarResolver::builtins_only())
        .expect("MIN/MAX of numbers");
    for v in [a, b] {
        assert_ne!(
            compare_values(&out[0]["min_v"], v),
            Some(Ordering::Greater),
            "MIN of {a:?} {b:?}"
        );
        assert_ne!(
            compare_values(&out[0]["max_v"], v),
            Some(Ordering::Less),
            "MAX of {a:?} {b:?}"
        );
    }
}

/// Every comparison path agrees, and the order is transitive.
pub fn check(data: &[u8]) -> bool {
    let mut input = Input(data);
    let values = [input.number(), input.number(), input.number()];
    check_order(&values);
    check_index_key(&values);

    let interner = Interner::new();
    let key = interner
        .touch_ind("v")
        .expect("one name fits the interner")
        .into_key();
    let field = FieldId::new(key.id()).expect("interner ids are nonzero");
    let path = IdPath::new(vec![field]).expect("a path of one field");
    check_order_by(&interner, &path, &values);
    for stored in &values {
        for literal in &values {
            if !float_and_decimal(&[stored, literal]) {
                check_filters(&interner, &key, &path, stored, literal);
                check_min_max(&interner, &key, &path, stored, literal);
            }
        }
    }
    true
}
