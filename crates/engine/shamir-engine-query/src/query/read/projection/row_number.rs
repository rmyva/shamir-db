//! A numeric row has no decimal: how a computed decimal travels.

use std::borrow::Cow;

use rust_decimal::prelude::ToPrimitive;
use rust_decimal::Decimal;
use shamir_types::types::value::QueryValue;

/// `value` without decimals. With `always_float` each becomes `F64`, as the
/// fast-path `avg` answers; otherwise the integer it is exactly, else `F64`.
pub fn without_decimals(value: &QueryValue, always_float: bool) -> Cow<'_, QueryValue> {
    if !has_decimal(value) {
        return Cow::Borrowed(value);
    }
    let convert = |item: &QueryValue| without_decimals(item, always_float).into_owned();
    Cow::Owned(match value {
        QueryValue::Dec(decimal) => number(*decimal, always_float),
        QueryValue::List(items) => QueryValue::List(items.iter().map(convert).collect()),
        QueryValue::Map(map) => QueryValue::Map(
            map.iter()
                .map(|(key, item)| (key.clone(), convert(item)))
                .collect(),
        ),
        other => other.clone(),
    })
}

fn has_decimal(value: &QueryValue) -> bool {
    match value {
        QueryValue::Dec(_) => true,
        QueryValue::List(items) => items.iter().any(has_decimal),
        QueryValue::Map(map) => map.values().any(has_decimal),
        _ => false,
    }
}

fn number(decimal: Decimal, always_float: bool) -> QueryValue {
    if !always_float && decimal.fract().is_zero() {
        if let Some(int) = decimal.to_i64() {
            return QueryValue::Int(int);
        }
        if let Some(int) = decimal.to_u64() {
            return QueryValue::from(int);
        }
    }
    decimal.to_f64().map_or(QueryValue::Null, QueryValue::F64)
}
