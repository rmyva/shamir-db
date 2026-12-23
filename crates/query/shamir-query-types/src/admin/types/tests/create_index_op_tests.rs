//! Numeric-wire round-trip tests for `CreateIndexOp` covering-index `include`.

use shamir_types::mpack;

use crate::admin::CreateIndexOp;

use crate::read::{FieldId, IdPath};

fn id_path(id: u64) -> IdPath {
    IdPath::new(vec![FieldId::new(id).unwrap()]).unwrap()
}

fn numeric_bytes(v: &CreateIndexOp) -> Vec<u8> {
    crate::wire::codec::wire_encode(v).expect("numeric serialize")
}

/// Confirm that `include` round-trips through the numeric wire and that the
/// serialized bytes match the design-derived numeric shape: fields at the
/// declaration slots (0 create_index, 1 table, 2 fields, 3 unique, 4 sorted,
/// 5 repo) with `include` at slot 14; omitted optional slots leave gaps.
#[test]
fn create_index_op_include_round_trip() {
    let op = CreateIndexOp {
        create_index: "idx_email".to_string(),
        table: "users".to_string(),
        fields: vec![id_path(1)],
        unique: false,
        sorted: true,
        repo: "main".to_string(),
        index_type: None,
        fts_tokenizer: None,
        fts_language: None,
        functional_op: None,
        functional_args: None,
        vector_dim: None,
        vector_metric: None,
        vector_quantization: None,
        include: vec![id_path(5), id_path(3)],
        if_not_exists: false,
    };

    let expected = [
        0x87, 0x00, 0xa9, b'i', b'd', b'x', b'_', b'e', b'm', b'a', b'i', b'l', 0x01, 0xa5, b'u',
        b's', b'e', b'r', b's', 0x02, 0x91, 0x91, 0x01, 0x03, 0xc2, 0x04, 0xc3, 0x05, 0xa4, b'm',
        b'a', b'i', b'n', 0x0e, 0x92, 0x91, 0x05, 0x91, 0x03,
    ];
    assert_eq!(numeric_bytes(&op), expected);

    let named_payload = rmp_serde::to_vec_named(&mpack!({
        "create_index": "idx_email",
        "table": "users",
        "fields": [[1]],
        "unique": false,
        "sorted": true,
        "repo": "main",
        "include": [[5], [3]]
    }))
    .unwrap();
    assert!(
        crate::wire::codec::wire_decode::<CreateIndexOp>(&named_payload).is_err(),
        "named form is refused by the numeric wire decoder"
    );
    let bytes = numeric_bytes(&op);
    let back: CreateIndexOp = crate::wire::codec::wire_decode(&bytes).expect("numeric decode");
    assert_eq!(back, op);
}

/// Literal `functional_args` round-trip through the numeric wire; named
/// msgpack is refused because literal DVal values are numeric-only.
#[test]
fn functional_args_msgpack_round_trip() {
    // --- present: integer + string args ---
    let op_with_args = CreateIndexOp {
        create_index: "mod_idx".to_string(),
        table: "items".to_string(),
        fields: vec![id_path(2)],
        unique: false,
        sorted: false,
        repo: "main".to_string(),
        index_type: Some("functional".to_string()),
        fts_tokenizer: None,
        fts_language: None,
        functional_op: Some("mod".to_string()),
        functional_args: Some(vec![
            crate::ops::write::DVal::Int(10),
            crate::ops::write::DVal::String("base".to_owned()),
        ]),
        vector_dim: None,
        vector_metric: None,
        vector_quantization: None,
        include: Vec::new(),
        if_not_exists: false,
    };

    let bytes = numeric_bytes(&op_with_args);
    let back: CreateIndexOp = crate::wire::codec::wire_decode(&bytes).expect("numeric deserialize");
    assert_eq!(
        back, op_with_args,
        "functional_args round-trip mismatch (present)"
    );
    let named = rmp_serde::to_vec_named(&mpack!({
        "create_index": "mod_idx",
        "table": "items",
        "fields": [[2]],
        "functional_args": [10, "base"],
        "repo": "main"
    }))
    .unwrap();
    assert!(
        crate::wire::codec::wire_decode::<CreateIndexOp>(&named).is_err(),
        "named form is refused by the numeric wire decoder"
    );

    // --- absent: None must survive round-trip and be omitted from bytes ---
    let op_no_args = CreateIndexOp {
        create_index: "lower_idx".to_string(),
        table: "users".to_string(),
        fields: vec![id_path(3)],
        unique: false,
        sorted: false,
        repo: "main".to_string(),
        index_type: Some("functional".to_string()),
        fts_tokenizer: None,
        fts_language: None,
        functional_op: Some("lower".to_string()),
        functional_args: None,
        vector_dim: None,
        vector_metric: None,
        vector_quantization: None,
        include: Vec::new(),
        if_not_exists: false,
    };

    let bytes_no_args = numeric_bytes(&op_no_args);
    let back_no_args: CreateIndexOp =
        crate::wire::codec::wire_decode(&bytes_no_args).expect("numeric deserialize");
    assert_eq!(
        back_no_args, op_no_args,
        "functional_args round-trip mismatch (absent)"
    );
    assert!(
        back_no_args.functional_args.is_none(),
        "functional_args absent after round-trip"
    );
}

/// Without `include`, the slot-14 key must be absent in the serialized
/// output (skip_serializing_if = "Vec::is_empty") and a payload that
/// doesn't have the key at all parses back with an empty `include`.
#[test]
fn create_index_op_no_include_omitted() {
    let op = CreateIndexOp {
        create_index: "idx_name".to_string(),
        table: "users".to_string(),
        fields: vec![id_path(3)],
        unique: false,
        sorted: true,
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
    };

    let expected = [
        0x86, 0x00, 0xa8, b'i', b'd', b'x', b'_', b'n', b'a', b'm', b'e', 0x01, 0xa5, b'u', b's',
        b'e', b'r', b's', 0x02, 0x91, 0x91, 0x03, 0x03, 0xc2, 0x04, 0xc3, 0x05, 0xa4, b'm', b'a',
        b'i', b'n',
    ];
    assert_eq!(numeric_bytes(&op), expected);

    let parsed: CreateIndexOp = crate::wire::codec::wire_decode(&expected).unwrap();
    assert!(parsed.include.is_empty());
}

// =========================================================================
// V5.2 (#411) — vector_quantization wire back-compat
// =========================================================================

/// Old payload WITHOUT `vector_quantization` (pre-#411 client) must parse
/// to `None` — the legacy unquantized f32 path, bit-for-bit.
#[test]
fn vector_quantization_absent_parses_to_none() {
    let old_bytes = [
        0x89, 0x00, 0xa7, b'v', b'e', b'c', b'_', b'i', b'd', b'x', 0x01, 0xa4, b'd', b'o', b'c',
        b's', 0x02, 0x91, 0x91, 0x04, 0x03, 0xc2, 0x04, 0xc2, 0x05, 0xa4, b'm', b'a', b'i', b'n',
        0x06, 0xa6, b'v', b'e', b'c', b't', b'o', b'r', 0x0b, 0xcc, 0x80, 0x0c, 0xa6, b'c', b'o',
        b's', b'i', b'n', b'e',
    ];
    let parsed: CreateIndexOp = crate::wire::codec::wire_decode(&old_bytes).unwrap();
    assert!(
        parsed.vector_quantization.is_none(),
        "pre-#411 payload should parse vector_quantization to None"
    );
}

/// `vector_quantization: "sq8"` round-trips through the numeric wire and
/// appears at its declaration slot 13 in the serialized output.
#[test]
fn vector_quantization_sq8_round_trip() {
    let op = CreateIndexOp {
        create_index: "vec_idx".to_string(),
        table: "docs".to_string(),
        fields: vec![id_path(4)],
        unique: false,
        sorted: false,
        repo: "main".to_string(),
        index_type: Some("vector".to_string()),
        fts_tokenizer: None,
        fts_language: None,
        functional_op: None,
        functional_args: None,
        vector_dim: Some(128),
        vector_metric: Some("cosine".to_string()),
        vector_quantization: Some("sq8".to_string()),
        include: Vec::new(),
        if_not_exists: false,
    };

    let expected = [
        0x8a, 0x00, 0xa7, b'v', b'e', b'c', b'_', b'i', b'd', b'x', 0x01, 0xa4, b'd', b'o', b'c',
        b's', 0x02, 0x91, 0x91, 0x04, 0x03, 0xc2, 0x04, 0xc2, 0x05, 0xa4, b'm', b'a', b'i', b'n',
        0x06, 0xa6, b'v', b'e', b'c', b't', b'o', b'r', 0x0b, 0xcc, 0x80, 0x0c, 0xa6, b'c', b'o',
        b's', b'i', b'n', b'e', 0x0d, 0xa3, b's', b'q', b'8',
    ];
    assert_eq!(numeric_bytes(&op), expected);

    let back: CreateIndexOp = crate::wire::codec::wire_decode(&numeric_bytes(&op)).unwrap();
    assert_eq!(back.vector_quantization.as_deref(), Some("sq8"));
    assert_eq!(back, op);
}

#[test]
fn valid_fts_tokenizer_dsl_values_remain_accepted() {
    let mut op = CreateIndexOp {
        create_index: "idx".into(),
        table: "docs".into(),
        fields: vec![id_path(1)],
        unique: false,
        sorted: false,
        repo: "main".into(),
        index_type: Some("fts".into()),
        fts_tokenizer: Some("ngram12".into()),
        fts_language: None,
        functional_op: None,
        functional_args: None,
        vector_dim: None,
        vector_metric: None,
        vector_quantization: None,
        include: vec![],
        if_not_exists: false,
    };
    let bytes = numeric_bytes(&op);
    assert!(crate::wire::codec::wire_decode::<CreateIndexOp>(&bytes).is_ok());
    op.fts_tokenizer = Some("invalid".into());
    let bytes = numeric_bytes(&op);
    assert!(crate::wire::codec::wire_decode::<CreateIndexOp>(&bytes).is_err());
}

#[test]
fn invalid_index_option_values_are_rejected() {
    let mut invalid_metric = CreateIndexOp {
        create_index: "idx".into(),
        table: "docs".into(),
        fields: vec![id_path(1)],
        unique: false,
        sorted: false,
        repo: "main".into(),
        index_type: Some("vector".into()),
        fts_tokenizer: None,
        fts_language: None,
        functional_op: None,
        functional_args: None,
        vector_dim: Some(128),
        vector_metric: Some("metric_typo".into()),
        vector_quantization: None,
        include: vec![],
        if_not_exists: false,
    };
    let bytes = numeric_bytes(&invalid_metric);
    assert!(crate::wire::codec::wire_decode::<CreateIndexOp>(&bytes).is_err());

    invalid_metric.vector_metric = None;
    invalid_metric.vector_dim = Some(0);
    let zero_dimension = numeric_bytes(&invalid_metric);
    let decoded: CreateIndexOp = crate::wire::codec::wire_decode(&zero_dimension).unwrap();
    assert_eq!(decoded.vector_dim, Some(0));
}

#[test]
fn vector_quantization_none_omitted_from_output() {
    let op = CreateIndexOp {
        create_index: "vec_idx".to_string(),
        table: "docs".to_string(),
        fields: vec![id_path(4)],
        unique: false,
        sorted: false,
        repo: "main".to_string(),
        index_type: Some("vector".to_string()),
        fts_tokenizer: None,
        fts_language: None,
        functional_op: None,
        functional_args: None,
        vector_dim: Some(128),
        vector_metric: Some("cosine".to_string()),
        vector_quantization: None,
        include: Vec::new(),
        if_not_exists: false,
    };

    let expected = [
        0x89, 0x00, 0xa7, b'v', b'e', b'c', b'_', b'i', b'd', b'x', 0x01, 0xa4, b'd', b'o', b'c',
        b's', 0x02, 0x91, 0x91, 0x04, 0x03, 0xc2, 0x04, 0xc2, 0x05, 0xa4, b'm', b'a', b'i', b'n',
        0x06, 0xa6, b'v', b'e', b'c', b't', b'o', b'r', 0x0b, 0xcc, 0x80, 0x0c, 0xa6, b'c', b'o',
        b's', b'i', b'n', b'e',
    ];
    assert_eq!(numeric_bytes(&op), expected);
}
