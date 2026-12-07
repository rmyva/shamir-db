//! Accept seeds: produced ONLY by the crate's real encoders
//! (`encode_params` / `QueryValue::to_bytes`), never hand-typed bytes.

use crate::runtime::params::Params;
use crate::wasm::bindings::decode_guest_params;
use crate::wasm::encode_params;
use shamir_types::types::common::new_map;
use shamir_types::types::value::QueryValue;

/// The canonical accepted params seed, built through `Params` + `encode_params`.
pub(crate) fn seed_params_bytes() -> Vec<u8> {
    encode_params(&seed_params()).expect("encode_params of seed params")
}

/// The seed params (decoded reference value).
pub(crate) fn seed_params() -> Params {
    let mut nested = new_map();
    nested.insert("bin".to_string(), QueryValue::Bin(vec![0, 255, 127, 128]));
    nested.insert(
        "list".to_string(),
        QueryValue::List(vec![QueryValue::Null, QueryValue::Int(-42)]),
    );
    let mut params = Params::new();
    params.set("flag", QueryValue::Bool(true));
    params.set("nested", QueryValue::Map(nested));
    params
}

/// Accepted-seed control: decode(encode(x)) == x as DECODED VALUES, and the
/// encoder is canonical (`QueryValue::Map.to_bytes` reproduces the bytes).
pub(crate) fn assert_round_trip_control() {
    let seed = seed_params();
    let bytes = seed_params_bytes();
    let decoded = decode_guest_params(&bytes).expect("control seed must decode");
    assert_eq!(
        decoded.raw(),
        seed.raw(),
        "decoded value differs from the encoder's seed"
    );
    let canonical = QueryValue::Map(seed.raw().clone())
        .to_bytes()
        .expect("canonical encode");
    assert_eq!(
        bytes.as_slice(),
        canonical.as_ref(),
        "encode_params is not canonical against QueryValue::to_bytes"
    );
}

/// A `QueryValue::List` seed (fixarray header) produced by the real encoder.
pub(crate) fn seed_list_bytes() -> Vec<u8> {
    let list = QueryValue::List(vec![
        QueryValue::Int(1),
        QueryValue::Str("s".into()),
        QueryValue::Bool(false),
    ]);
    list.to_bytes().expect("encode seed list").to_vec()
}

/// A `QueryValue::Str` seed (fixstr header) produced by the real encoder —
/// lets the mutation matrix inflate a declared string length.
pub(crate) fn seed_str_bytes() -> Vec<u8> {
    QueryValue::Str("hello".into())
        .to_bytes()
        .expect("encode seed str")
        .to_vec()
}

/// A `QueryValue::Bin` seed (bin8 header) produced by the real encoder —
/// lets the mutation matrix inflate a declared byte-string length.
pub(crate) fn seed_bin_bytes() -> Vec<u8> {
    QueryValue::Bin(vec![0x00, 0xff, 0x7f, 0x80])
        .to_bytes()
        .expect("encode seed bin")
        .to_vec()
}
