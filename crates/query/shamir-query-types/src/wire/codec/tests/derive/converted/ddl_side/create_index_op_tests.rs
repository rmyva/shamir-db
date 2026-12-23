//! Standalone exact-byte oracles for `CreateIndexOp` (a plain serde struct,
//! not `WireCodec`-derived): `wire_encode` substitutes declaration-order ids
//! for the string keys; `repo` has no skip rule and is always present.
//!
//! Field ids (declaration order, verified against `index_ops.rs`):
//! create_index=0, table=1, fields=2, unique=3, sorted=4, repo=5,
//! index_type=6, fts_tokenizer=7, fts_language=8, functional_op=9,
//! functional_args=10, vector_dim=11, vector_metric=12,
//! vector_quantization=13, include=14, if_not_exists=15.
//! 16 declared fields -> every numeric golden starts with the map16 header
//! `de 00 10`, even when most members are skipped.

use crate::admin::CreateIndexOp;
use crate::filter::FilterValue;
use crate::ops::write::DVal;
use crate::wire::codec::tests::derive::typed_error_contract::{self, Expected};
use crate::wire::codec::{wire_decode, wire_encode, StrictIdsError};
use shamir_types::mpack;

fn id_path(value: u64) -> crate::read::IdPath {
    crate::read::IdPath::new(vec![field_id(value)]).unwrap()
}

fn field_id(value: u64) -> crate::read::FieldId {
    crate::read::FieldId::new(value).unwrap()
}

/// Minimal numeric op: fields contains the IdPath `[[1]]`.
const MINIMAL_NUMERIC: &[u8] = &[
    0x86, //
    0x00, 0xa2, b'i', b'x', // create_index: "ix"
    0x01, 0xa1, b't', // table: "t"
    0x02, 0x91, 0x91, 0x01, // fields: [[1]]
    0x03, 0xc2, // unique: false
    0x04, 0xc2, // sorted: false
    0x05, 0xa4, b'm', b'a', b'i', b'n', // repo: "main"
];

fn minimal_op() -> CreateIndexOp {
    CreateIndexOp {
        create_index: "ix".to_string(),
        table: "t".to_string(),
        fields: vec![id_path(1)],
        unique: false,
        sorted: false,
        repo: "main".to_string(),
        index_type: None,
        fts_tokenizer: None,
        fts_language: None,
        functional_op: None,
        functional_args: None,
        vector_dim: None,
        vector_metric: None,
        vector_quantization: None,
        include: Vec::new(),
        if_not_exists: false,
    }
}

/// Every optional member present: 16 written entries -> map16 `de 00 10`.
/// Exact numeric bytes use IdPath segment ids in fields and include.
const FULL_NUMERIC: &[u8] = &[
    0xde, 0x00, 0x10, //
    0x00, 0xa2, b'i', b'x', // create_index
    0x01, 0xa1, b't', // table
    0x02, 0x91, 0x91, 0x01, // fields: [[1]]
    0x03, 0xc3, // unique
    0x04, 0xc3, // sorted (codec-level only; unique+sorted is engine-rejected)
    0x05, 0xa4, b'm', b'a', b'i', b'n', // repo
    0x06, 0xa3, b'f', b't', b's', // index_type
    0x07, 0xaa, b'w', b'h', b'i', b't', b'e', b's', b'p', b'a', b'c', b'e', // fts_tokenizer
    0x08, 0xa2, b'e', b'n', // fts_language
    0x09, 0xa5, b'l', b'o', b'w', b'e', b'r', // functional_op
    0x0a, 0x91, 0x03, // functional_args: [Int(3)]
    0x0b, 0x08, // vector_dim: 8
    0x0c, 0xa2, b'l', b'2', // vector_metric
    0x0d, 0xa3, b's', b'q', b'8', // vector_quantization
    0x0e, 0x91, 0x91, 0x02, // include: [[2]]
    0x0f, 0xc3, // if_not_exists
];

fn full_op() -> CreateIndexOp {
    CreateIndexOp {
        unique: true,
        sorted: true,
        index_type: Some("fts".to_string()),
        fts_tokenizer: Some("whitespace".to_string()),
        fts_language: Some("en".to_string()),
        functional_op: Some("lower".to_string()),
        functional_args: Some(vec![DVal::Int(3)]),
        vector_dim: Some(8),
        vector_metric: Some("l2".to_string()),
        vector_quantization: Some("sq8".to_string()),
        include: vec![id_path(2)],
        if_not_exists: true,
        ..minimal_op()
    }
}

#[test]
fn functional_args_numeric_dval_map_bytes_and_named_refusal() {
    let field = crate::read::FieldId::new(300).unwrap();
    let mut map = shamir_types::types::common::TMap::default();
    map.insert(field, DVal::Int(42));
    let op = CreateIndexOp {
        functional_args: Some(vec![DVal::Map(map)]),
        ..minimal_op()
    };
    let bytes = wire_encode(&op).unwrap();
    assert!(bytes
        .windows(8)
        .any(|window| window == [0x0a, 0x91, 0x81, 0xc4, 0x02, 0x2c, 0x01, 0x2a]));
    assert_eq!(wire_decode::<CreateIndexOp>(&bytes).unwrap(), op);
    let named_values = rmp_serde::to_vec_named(&shamir_types::mpack!({
        "create_index": "ix",
        "table": "t",
        "fields": [["a"]],
        "functional_args": [42],
        "repo": "main"
    }))
    .unwrap();
    let error = wire_decode::<CreateIndexOp>(&named_values).expect_err("named form refused");
    assert!(
        typed_error_contract::matches(&error, Expected::InvalidIdentifier),
        "unexpected error: {error:?}"
    );
}

#[test]
fn functional_args_refuse_executable_and_reflective_dvals_on_numeric_encode() {
    let field = crate::read::FieldId::new(300).unwrap();
    let values = [
        DVal::Executable(FilterValue::Int(1)),
        DVal::ReflectiveKey { scope: 0, field },
    ];
    for value in values {
        let op = CreateIndexOp {
            functional_args: Some(vec![value]),
            ..minimal_op()
        };
        assert!(wire_encode(&op).is_err());
    }
}

#[test]
fn create_index_op_has_exact_numeric_bytes_and_refuses_named_bytes() {
    let op = minimal_op();
    assert_eq!(wire_encode(&op).unwrap(), MINIMAL_NUMERIC);
    assert_eq!(wire_decode::<CreateIndexOp>(MINIMAL_NUMERIC).unwrap(), op);
    let named_payload = rmp_serde::to_vec_named(&mpack!({
        "create_index": "ix",
        "table": "t",
        "fields": [[1]],
        "unique": false,
        "sorted": false,
        "repo": "main"
    }))
    .unwrap();
    let error = wire_decode::<CreateIndexOp>(&named_payload).expect_err("named form refused");
    assert!(
        typed_error_contract::matches(&error, Expected::InvalidIdentifier),
        "unexpected error: {error:?}"
    );

    let full = full_op();
    assert_eq!(wire_encode(&full).unwrap(), FULL_NUMERIC);
    assert_eq!(wire_decode::<CreateIndexOp>(FULL_NUMERIC).unwrap(), full);
    let named_full = rmp_serde::to_vec_named(&mpack!({
        "create_index": "ix",
        "table": "t",
        "fields": [[1]],
        "unique": true,
        "sorted": true,
        "repo": "main",
        "index_type": "fts",
        "fts_tokenizer": "whitespace",
        "fts_language": "en",
        "functional_op": "lower",
        "functional_args": [3],
        "vector_dim": 8,
        "vector_metric": "l2",
        "vector_quantization": "sq8",
        "include": [[2]],
        "if_not_exists": true
    }))
    .unwrap();
    let error = wire_decode::<CreateIndexOp>(&named_full).expect_err("named form refused");
    assert!(
        typed_error_contract::matches(&error, Expected::InvalidIdentifier),
        "unexpected error: {error:?}"
    );
}

#[test]
fn create_index_op_accepts_every_fts_tokenizer_form() {
    // accepted by `valid_fts_tokenizer`: numeric IdPath bytes stay exact.
    // numeric goldens: fixmap7 header + the minimal-op entries
    // [00+a2"ix"=4][01+a1"t"=3][02+91 91 a1"a"=5][03+c2=2][04+c2=2]
    // [05+a4"main"=6] + [07 + fixstr(tokenizer)]. Totals: whitespace 32,
    // unicode 29, ngram 27, ngram3 28, stemmed_en 32 bytes.
    let cases: [(&str, &[u8]); 5] = [
        (
            "whitespace",
            &[
                0x87, 0x00, 0xa2, b'i', b'x', 0x01, 0xa1, b't', 0x02, 0x91, 0x91, 0x01, 0x03, 0xc2,
                0x04, 0xc2, 0x05, 0xa4, b'm', b'a', b'i', b'n', // fts_tokenizer: "whitespace"
                0x07, 0xaa, b'w', b'h', b'i', b't', b'e', b's', b'p', b'a', b'c', b'e',
            ],
        ),
        (
            "unicode",
            &[
                0x87, 0x00, 0xa2, b'i', b'x', 0x01, 0xa1, b't', 0x02, 0x91, 0x91, 0x01, 0x03, 0xc2,
                0x04, 0xc2, 0x05, 0xa4, b'm', b'a', b'i', b'n', // fts_tokenizer: "unicode"
                0x07, 0xa7, b'u', b'n', b'i', b'c', b'o', b'd', b'e',
            ],
        ),
        (
            "ngram",
            &[
                0x87, 0x00, 0xa2, b'i', b'x', 0x01, 0xa1, b't', 0x02, 0x91, 0x91, 0x01, 0x03, 0xc2,
                0x04, 0xc2, 0x05, 0xa4, b'm', b'a', b'i', b'n', // fts_tokenizer: "ngram"
                0x07, 0xa5, b'n', b'g', b'r', b'a', b'm',
            ],
        ),
        (
            "ngram3",
            &[
                0x87, 0x00, 0xa2, b'i', b'x', 0x01, 0xa1, b't', 0x02, 0x91, 0x91, 0x01, 0x03, 0xc2,
                0x04, 0xc2, 0x05, 0xa4, b'm', b'a', b'i', b'n', // fts_tokenizer: "ngram3"
                0x07, 0xa6, b'n', b'g', b'r', b'a', b'm', b'3',
            ],
        ),
        (
            "stemmed_en",
            &[
                0x87, 0x00, 0xa2, b'i', b'x', 0x01, 0xa1, b't', 0x02, 0x91, 0x91, 0x01, 0x03, 0xc2,
                0x04, 0xc2, 0x05, 0xa4, b'm', b'a', b'i', b'n', // fts_tokenizer: "stemmed_en"
                0x07, 0xaa, b's', b't', b'e', b'm', b'm', b'e', b'd', b'_', b'e', b'n',
            ],
        ),
    ];
    for (tokenizer, bytes) in cases {
        let mut op = minimal_op();
        op.fts_tokenizer = Some(tokenizer.to_string());
        assert_eq!(wire_encode(&op).unwrap(), bytes, "tokenizer {tokenizer}");
        assert_eq!(wire_decode::<CreateIndexOp>(bytes).unwrap(), op);
        let named = rmp_serde::to_vec_named(&serde_json::json!({
            "create_index": "ix",
            "table": "t",
            "fields": [[1]],
            "unique": false,
            "sorted": false,
            "repo": "main",
            "fts_tokenizer": tokenizer
        }))
        .unwrap();
        let error = wire_decode::<CreateIndexOp>(&named).expect_err("named form refused");
        assert!(
            typed_error_contract::matches(&error, Expected::InvalidIdentifier),
            "tokenizer {tokenizer}: unexpected error: {error:?}"
        );
    }
}

#[test]
fn create_index_op_rejects_unknown_tokenizer() {
    // "bogus" fails the custom `deserialize_fts_tokenizer` validator.
    // 5 written entries -> fixmap5 header.
    let bogus = [
        &[
            0x85, 0x00, 0xa2, b'i', b'x', 0x01, 0xa1, b't', 0x02, 0x91, 0x91, 0x01, 0x05, 0xa4,
            b'm', b'a', b'i', b'n',
        ][..],
        &[0x07, 0xa5],
        b"bogus",
    ]
    .concat();
    assert_error(&bogus, Expected::Decode);
}

#[test]
fn create_index_op_rejects_unknown_member_and_positional_payload() {
    // Unknown member id 16 (deny_unknown_fields); 5 written entries -> fixmap5.
    let unknown = [
        &[
            0x85, 0x00, 0xa2, b'i', b'x', 0x01, 0xa1, b't', 0x02, 0x91, 0x91, 0x01, 0x05, 0xa4,
            b'm', b'a', b'i', b'n',
        ][..],
        &[0x10, 0xc0],
    ]
    .concat();
    assert_error(&unknown, Expected::Decode);
    // Positional array payload instead of the member map.
    let positional = [0x92, 0xa2, b'i', b'x', 0xa1, b't'];
    assert!(matches!(
        wire_decode::<CreateIndexOp>(&positional),
        Err(StrictIdsError::PositionalStruct)
    ));
}

fn assert_error(bytes: &[u8], expected: Expected) {
    let error = wire_decode::<CreateIndexOp>(bytes).expect_err("invalid bytes decoded");
    assert!(
        typed_error_contract::matches(&error, expected),
        "{bytes:02x?} gave {error:?}, expected {expected:?}"
    );
}
