//! Round-trip oracles for the strict Postcard helper: every primitive shape
//! the retired generic codec's tests used to cover, plus the canonical error
//! shape. Byte-level expectations live in `postcard_golden_tests`; refusals in
//! `postcard_refusal_tests`.

use crate::codecs::basic::postcard::{from_bytes, to_bytes, PostcardError};

/// Decode budget used throughout: comfortably above every fixture here, so a
/// `TooLarge` refusal can never be mistaken for a shape failure.
const MAX_BYTES: usize = 1 << 16;

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct TestStruct {
    name: String,
    age: u32,
}

#[test]
fn test_roundtrip_struct() {
    let original = TestStruct {
        name: "Alice".to_string(),
        age: 30,
    };

    let bytes = to_bytes(&original).unwrap();
    let deserialized: TestStruct = from_bytes(&bytes, MAX_BYTES).unwrap();

    assert_eq!(original, deserialized);
}

#[test]
fn test_roundtrip_i64_bounds() {
    for &val in &[
        0i64,
        1,
        -1,
        i64::MIN,
        i64::MAX,
        i32::MIN as i64,
        i32::MAX as i64,
    ] {
        let bytes = to_bytes(&val).unwrap();
        let out: i64 = from_bytes(&bytes, MAX_BYTES).unwrap();
        assert_eq!(out, val, "i64 roundtrip for {val}");
    }
}

#[test]
fn test_roundtrip_u64_bounds() {
    for &val in &[
        0u64,
        1,
        255,
        256,
        u16::MAX as u64,
        u32::MAX as u64,
        u64::MAX,
    ] {
        let bytes = to_bytes(&val).unwrap();
        let out: u64 = from_bytes(&bytes, MAX_BYTES).unwrap();
        assert_eq!(out, val, "u64 roundtrip for {val}");
    }
}

#[test]
fn test_roundtrip_f64() {
    for &val in &[0.0f64, -0.0, 1.5, -99.999, f64::MIN, f64::MAX] {
        let bytes = to_bytes(&val).unwrap();
        let out: f64 = from_bytes(&bytes, MAX_BYTES).unwrap();
        assert_eq!(out.to_bits(), val.to_bits(), "f64 roundtrip for {val}");
    }
}

#[test]
fn test_roundtrip_bool() {
    let bytes_t = to_bytes(&true).unwrap();
    let bytes_f = to_bytes(&false).unwrap();
    assert!(from_bytes::<bool>(&bytes_t, MAX_BYTES).unwrap());
    assert!(!from_bytes::<bool>(&bytes_f, MAX_BYTES).unwrap());
}

#[test]
fn test_roundtrip_string_shapes() {
    let cases = vec![
        String::new(),
        "a".to_string(),
        "hello world".to_string(),
        "Привет мир".to_string(),
        "🚀🎉🔥".to_string(),
        "x".repeat(10_000),
    ];
    for s in cases {
        let bytes = to_bytes(&s).unwrap();
        let out: String = from_bytes(&bytes, MAX_BYTES).unwrap();
        assert_eq!(out, s);
    }
}

#[test]
fn test_roundtrip_vec_and_nested() {
    let empty: Vec<i32> = vec![];
    assert_eq!(
        from_bytes::<Vec<i32>>(&to_bytes(&empty).unwrap(), MAX_BYTES).unwrap(),
        empty
    );

    let nested = vec![vec![1, 2], vec![3], vec![]];
    assert_eq!(
        from_bytes::<Vec<Vec<i32>>>(&to_bytes(&nested).unwrap(), MAX_BYTES).unwrap(),
        nested
    );
}

#[test]
fn test_roundtrip_tuple_and_option() {
    let t = (1i32, "hello".to_string(), 4.567f64);
    assert_eq!(
        from_bytes::<(i32, String, f64)>(&to_bytes(&t).unwrap(), MAX_BYTES).unwrap(),
        t
    );

    let some = Some(42i32);
    let none: Option<i32> = None;
    assert_eq!(
        from_bytes::<Option<i32>>(&to_bytes(&some).unwrap(), MAX_BYTES).unwrap(),
        some
    );
    assert_eq!(
        from_bytes::<Option<i32>>(&to_bytes(&none).unwrap(), MAX_BYTES).unwrap(),
        none
    );
}

#[test]
fn helper_errors_have_a_canonical_shape() {
    assert!(matches!(
        from_bytes::<i32>(&[], MAX_BYTES),
        Err(PostcardError::Truncated)
    ));
    let bytes = to_bytes(&42u64).unwrap();
    let value: u64 = from_bytes(&bytes, MAX_BYTES).unwrap();
    assert_eq!(value, 42);

    assert_eq!(
        PostcardError::Encode("bad".to_string()).to_string(),
        "Failed to encode data with postcard: bad"
    );
    assert_eq!(
        PostcardError::Decode("oops".to_string()).to_string(),
        "Failed to decode postcard data: oops"
    );
    assert_eq!(
        PostcardError::Truncated.to_string(),
        "Failed to decode postcard data: input truncated"
    );
    assert_eq!(
        PostcardError::TrailingBytes { remaining: 3 }.to_string(),
        "Failed to decode postcard data: 3 trailing byte(s) after the value"
    );
    assert_eq!(
        PostcardError::TooLarge {
            len: 9,
            max_bytes: 8
        }
        .to_string(),
        "Postcard input of 9 bytes exceeds the 8-byte decode cap"
    );
}
