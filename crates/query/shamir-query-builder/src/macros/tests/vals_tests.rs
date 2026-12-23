//! Tests for the `vals!` macro.

use shamir_query_types::filter::FilterValue;

use crate::val::lit;

#[test]
fn vals_macro_ints() {
    let from_macro: Vec<FilterValue> = vals![1, 2, 3];
    let from_builder: Vec<FilterValue> = vec![lit(1), lit(2), lit(3)];
    assert_eq!(from_macro, from_builder);
}

#[test]
fn vals_macro_mixed() {
    let from_macro: Vec<FilterValue> = vals!["a", 42, true];
    let from_builder: Vec<FilterValue> = vec![lit("a"), lit(42), lit(true)];
    assert_eq!(from_macro, from_builder);
}

#[test]
fn vals_macro_empty() {
    let from_macro: Vec<FilterValue> = vals![];
    let from_builder: Vec<FilterValue> = Vec::new();
    assert_eq!(from_macro, from_builder);
}

#[test]
fn vals_macro_trailing_comma() {
    let from_macro: Vec<FilterValue> = vals![1, 2,];
    let from_builder: Vec<FilterValue> = vec![lit(1), lit(2)];
    assert_eq!(from_macro, from_builder);
}

#[test]
fn vals_macro_wire_shape() {
    // FK1: FilterValue is numeric-only, so the named msgpack path emits the
    // same bytes as the wire codec: array(3) of {2:1}, {5:"hello"}, {1:true}.
    let v = vals![1, "hello", true];
    let bytes = rmp_serde::to_vec_named(&v).expect("serialize");
    assert_eq!(
        bytes,
        shamir_query_types::wire::codec::wire_encode(&v).expect("wire encode")
    );
    let back: Vec<FilterValue> =
        shamir_query_types::wire::codec::wire_decode(&bytes).expect("wire decode");
    assert_eq!(back, v);
    assert_eq!(
        bytes,
        [
            0x93, //
            0x81, 0x02, 0x01, //
            0x81, 0x05, 0xa5, b'h', b'e', b'l', b'l', b'o', //
            0x81, 0x01, 0xc3,
        ]
    );
}
