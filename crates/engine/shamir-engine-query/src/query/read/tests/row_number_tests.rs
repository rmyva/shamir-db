//! A numeric row has no decimal: computed values become numbers.

use std::borrow::Cow;

use rust_decimal::Decimal;
use shamir_types::types::value::QueryValue;

use crate::query::read::projection::row_number::without_decimals;

fn dec(text: &str) -> QueryValue {
    QueryValue::Dec(text.parse::<Decimal>().expect("decimal"))
}

#[test]
fn a_whole_decimal_is_an_integer_and_a_fraction_a_float() {
    assert_eq!(*without_decimals(&dec("40"), false), QueryValue::Int(40));
    assert_eq!(*without_decimals(&dec("2.5"), false), QueryValue::F64(2.5));
    let above_i64 = i64::MAX as u64 + 1;
    assert_eq!(
        *without_decimals(&dec(&above_i64.to_string()), false),
        QueryValue::from(above_i64)
    );
}

#[test]
fn a_statistic_is_a_float_even_when_whole() {
    assert_eq!(*without_decimals(&dec("2"), true), QueryValue::F64(2.0));
}

#[test]
fn nested_decimals_are_converted_and_the_rest_is_borrowed() {
    let list = QueryValue::List(vec![dec("1"), dec("1.5"), QueryValue::Int(3)]);
    assert_eq!(
        *without_decimals(&list, false),
        QueryValue::List(vec![
            QueryValue::Int(1),
            QueryValue::F64(1.5),
            QueryValue::Int(3),
        ])
    );
    let plain = QueryValue::Int(7);
    assert!(matches!(without_decimals(&plain, false), Cow::Borrowed(_)));
}
