//! Golden bytes for the Postcard helper, produced by the real encoder and
//! pinned here so any change to the wire shape fails loudly.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use crate::codecs::basic::postcard::{from_bytes, to_bytes};

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct SampleStruct {
    name: String,
    age: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
enum SampleEnum {
    Empty,
    Number(u32),
    Pair(u8, u8),
    Named { flag: bool },
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 3);
    for (index, byte) in bytes.iter().enumerate() {
        if index > 0 {
            out.push(' ');
        }
        write!(out, "{byte:02x}").expect("writing to a String cannot fail");
    }
    out
}

fn assert_golden<T>(label: &str, value: &T, expected: &[u8])
where
    T: serde::Serialize,
{
    let actual = match to_bytes(value) {
        Ok(bytes) => bytes,
        Err(error) => panic!("{label}: postcard encoding failed: {error}"),
    };

    let shared = actual.len().min(expected.len());
    let mismatch = actual
        .iter()
        .zip(expected.iter())
        .position(|(actual_byte, expected_byte)| actual_byte != expected_byte);
    let first_diff = if actual.len() == expected.len() {
        mismatch
    } else {
        Some(mismatch.unwrap_or(shared))
    };

    assert!(
        first_diff.is_none(),
        "{label}: postcard bytes differ\n  \
         actual   ({} bytes): {}\n  \
         expected ({} bytes): {}\n  \
         first differing offset: {first_diff:?}",
        actual.len(),
        hex(&actual),
        expected.len(),
        hex(expected),
    );
}

#[test]
fn golden_unsigned_integers_are_leb128_varints() {
    assert_golden("u8 5", &5u8, &[0x05]);
    assert_golden("u16 0xA5C7", &0xA5C7u16, &[0xC7, 0xCB, 0x02]);
    assert_golden(
        "u32 0xCDAB3412",
        &0xCDAB3412u32,
        &[0x92, 0xE8, 0xAC, 0xED, 0x0C],
    );
    assert_golden(
        "u64 0x1234_5678_90AB_CDEF",
        &0x1234_5678_90AB_CDEFu64,
        &[0xEF, 0x9B, 0xAF, 0x85, 0x89, 0xCF, 0x95, 0x9A, 0x12],
    );
}

#[test]
fn golden_signed_integers_are_zig_zag_varints() {
    assert_golden("i32 1", &1i32, &[0x02]);
    assert_golden("i32 -1", &-1i32, &[0x01]);
    assert_golden("i64 -2", &-2i64, &[0x03]);
}

#[test]
fn golden_bool_and_float() {
    assert_golden("bool true", &true, &[0x01]);
    assert_golden("bool false", &false, &[0x00]);
    assert_golden(
        "f64 1.5",
        &1.5f64,
        &[0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0xF8, 0x3F],
    );
}

#[test]
fn golden_unit_encodes_to_nothing() {
    assert_golden("unit", &(), &[]);
}

#[test]
fn golden_string_is_a_varint_length_and_the_utf8_bytes() {
    assert_golden("String \"hi\"", &"hi".to_string(), &[0x02, 0x68, 0x69]);
}

#[test]
fn golden_bytes_carry_a_length_prefix_but_arrays_do_not() {
    let owned = vec![0xAAu8, 0xBB, 0xCC];
    assert_golden("Vec<u8>", &owned, &[0x03, 0xAA, 0xBB, 0xCC]);
    let slice: &[u8] = &[0xAAu8, 0xBB, 0xCC];
    assert_golden("&[u8]", &slice, &[0x03, 0xAA, 0xBB, 0xCC]);
    assert_golden("[u8; 3]", &[0xAAu8, 0xBB, 0xCC], &[0xAA, 0xBB, 0xCC]);

    let mut expected = vec![0x82, 0x01];
    expected.extend(std::iter::repeat_n(0xABu8, 130));
    let long = vec![0xABu8; 130];
    assert_golden("Vec<u8> of 130 bytes", &long, &expected);
}

#[test]
fn golden_nested_vec_has_one_length_prefix_per_sequence() {
    let nested = vec![vec![1u8, 2], vec![3u8]];
    assert_golden(
        "Vec<Vec<u8>>",
        &nested,
        &[0x02, 0x02, 0x01, 0x02, 0x01, 0x03],
    );
}

#[test]
fn golden_tuple_is_its_fields_back_to_back() {
    assert_golden(
        "(u8, u32, &str)",
        &(1u8, 10u32, "Hello!"),
        &[0x01, 0x0A, 0x06, 0x48, 0x65, 0x6C, 0x6C, 0x6F, 0x21],
    );
}

#[test]
fn golden_option_is_one_discriminant_byte() {
    assert_golden("Some(42i32)", &Some(42i32), &[0x01, 0x54]);
    assert_golden("None::<i32>", &Option::<i32>::None, &[0x00]);
}

#[test]
fn golden_enum_is_a_variant_index_and_its_payload() {
    assert_golden("enum unit variant", &SampleEnum::Empty, &[0x00]);
    assert_golden(
        "enum newtype variant",
        &SampleEnum::Number(300),
        &[0x01, 0xAC, 0x02],
    );
    assert_golden(
        "enum tuple variant",
        &SampleEnum::Pair(1, 2),
        &[0x02, 0x01, 0x02],
    );
    assert_golden(
        "enum struct variant",
        &SampleEnum::Named { flag: true },
        &[0x03, 0x01],
    );
}

#[test]
fn golden_struct_is_its_fields_back_to_back() {
    assert_golden(
        "SampleStruct",
        &SampleStruct {
            name: "Al".to_string(),
            age: 30,
        },
        &[0x02, 0x41, 0x6C, 0x1E],
    );
}

#[test]
fn golden_map_is_a_varint_pair_count_and_the_pairs() {
    let mut map = BTreeMap::new();
    map.insert(1u8, 5u8);
    map.insert(2u8, 6u8);
    assert_golden("BTreeMap<u8, u8>", &map, &[0x02, 0x01, 0x05, 0x02, 0x06]);
}

#[test]
fn golden_usize_is_a_varint_not_a_fixed_u64_width() {
    assert_golden("u64 300", &300u64, &[0xAC, 0x02]);
    assert_golden("usize 300", &300usize, &[0xAC, 0x02]);
}

#[test]
fn roundtrips_through_the_strict_decoder() {
    let struct_value = SampleStruct {
        name: "Alice".to_string(),
        age: 30,
    };
    let bytes = to_bytes(&struct_value).unwrap();
    assert_eq!(
        from_bytes::<SampleStruct>(&bytes, 64).unwrap(),
        struct_value
    );

    let enum_value = SampleEnum::Named { flag: false };
    let bytes = to_bytes(&enum_value).unwrap();
    assert_eq!(from_bytes::<SampleEnum>(&bytes, 64).unwrap(), enum_value);

    let nested = vec![vec![1u8, 2], vec![], vec![3u8]];
    let bytes = to_bytes(&nested).unwrap();
    assert_eq!(from_bytes::<Vec<Vec<u8>>>(&bytes, 64).unwrap(), nested);

    let mut map = BTreeMap::new();
    map.insert(7u16, "seven".to_string());
    let bytes = to_bytes(&map).unwrap();
    assert_eq!(
        from_bytes::<BTreeMap<u16, String>>(&bytes, 64).unwrap(),
        map
    );
}
