use crate::filter::filter_enum::{check_filter_depth, Filter, MAX_FILTER_DEPTH};
use crate::filter::{Cond, FieldId, FilterValue, IdPath};

fn roundtrip_filter(f: &Filter) -> Filter {
    let bytes = crate::wire::codec::wire_encode(f).unwrap();
    crate::wire::codec::wire_decode(&bytes).unwrap()
}

#[test]
fn nested_filter_unknown_key_is_rejected() {
    let value = serde_json::json!({
        "op": "and",
        "filters": [
            {
                "op": "is_null",
                "field": [1],
                "stray": true
            }
        ]
    });
    assert!(serde_json::from_value::<Filter>(value).is_err());
}

#[test]
fn filter_named_grammar_is_refused_on_serialize_and_deserialize() {
    let filters = [
        Filter::IsNull {
            field: crate::read::FieldTarget::Source(
                IdPath::new(vec![FieldId::new(1).unwrap()]).unwrap(),
            ),
        },
        Filter::And {
            filters: vec![Filter::Not {
                filter: Box::new(Filter::Eq {
                    field: crate::read::FieldTarget::Source(
                        IdPath::new(vec![FieldId::new(2).unwrap(), FieldId::new(3).unwrap()])
                            .unwrap(),
                    ),
                    value: FilterValue::Int(7),
                }),
            }],
        },
    ];
    for filter in filters {
        let numeric = crate::wire::codec::wire_encode(&filter).unwrap();
        assert_eq!(
            crate::wire::codec::wire_decode::<Filter>(&numeric).unwrap(),
            filter
        );
        assert!(rmp_serde::to_vec_named(&filter).is_err());
    }

    // A direct no-wire named map, not a WireCodec encode, must be rejected.
    let named_is_null = [
        0x82, 0xa2, b'o', b'p', 0xa7, b'i', b's', b'_', b'n', b'u', b'l', b'l', 0xa5, b'f', b'i',
        b'e', b'l', b'd', 0x91, 0x01,
    ];
    assert!(rmp_serde::from_slice::<Filter>(&named_is_null).is_err());
    assert!(!crate::wire::codec::is_wire_mode());
}

#[test]
fn persisted_conditional_filter_rejects_unknown_filter_fields() {
    let value = serde_json::json!({
        "$cond": {
            "if": {
                "op": "and",
                "filters": [
                    {
                        "op": "is_null",
                        "field": [1],
                        "future_field": true
                    }
                ]
            },
            "then": 1,
            "else": 0
        }
    });
    let bytes = rmp_serde::to_vec_named(&value).unwrap();
    assert!(rmp_serde::from_slice::<FilterValue>(&bytes).is_err());
}

#[test]
fn fts_serde_round_trip() {
    let f = Filter::Fts {
        field: crate::read::FieldTarget::Source(
            IdPath::new(vec![FieldId::new(9).unwrap()]).unwrap(),
        ),
        query: "hello world".to_string(),
        mode: "and".to_string(),
        limit: None,
    };
    match &f {
        Filter::Fts {
            field,
            query,
            mode,
            limit,
        } => {
            assert_eq!(
                field,
                &crate::read::FieldTarget::Source(
                    IdPath::new(vec![FieldId::new(9).unwrap()]).unwrap()
                )
            );
            assert_eq!(query, "hello world");
            assert_eq!(mode, "and");
            assert_eq!(*limit, None);
        }
        _ => panic!("expected Fts"),
    }
    let f2 = roundtrip_filter(&f);
    assert_eq!(f, f2);
}

#[test]
fn fts_default_mode_is_and() {
    // Filter's named DTO is deliberately unavailable. The numeric Filter variant
    // omits optional/default members exactly as the wire grammar specifies.
    let bytes = [
        0x81, 0x18, 0x82, 0x00, 0x91, 0x01, 0x01, 0xa4, b't', b'e', b's', b't',
    ];
    match crate::wire::codec::wire_decode::<Filter>(&bytes).unwrap() {
        Filter::Fts { mode, limit, .. } => {
            assert_eq!(mode, "and");
            assert_eq!(limit, None);
        }
        other => panic!("expected Fts, got {other:?}"),
    }
}

#[test]
fn vector_similarity_serde_round_trip() {
    let f = Filter::VectorSimilarity {
        field: crate::read::FieldTarget::Source(
            IdPath::new(vec![FieldId::new(10).unwrap()]).unwrap(),
        ),
        query: vec![1.0, 0.0, 0.5],
        k: 10,
        ef_search: None,
        oversample: None,
    };
    match &f {
        Filter::VectorSimilarity {
            field, query, k, ..
        } => {
            assert_eq!(
                field,
                &crate::read::FieldTarget::Source(
                    IdPath::new(vec![FieldId::new(10).unwrap()]).unwrap()
                )
            );
            assert_eq!(query.len(), 3);
            assert_eq!(*k, 10);
        }
        _ => panic!("expected VectorSimilarity"),
    }
    let f2 = roundtrip_filter(&f);
    assert_eq!(f, f2);
}

/// V1.1 back-compat: a msgpack payload that OMITS `ef_search`/`oversample`
/// (old client) MUST deserialize with both fields = `None`. The server never
/// rejects a pre-V1.1 VectorSimilarity filter.
///
/// We build the "old" payload by serializing a `VectorSimilarity` with both
/// `None` fields — `skip_serializing_if = "Option::is_none"` ensures the
/// produced bytes contain NO `ef_search` / `oversample` keys at all (verified
/// by `vector_similarity_none_fields_omitted_from_wire`). We then decode those
/// bytes back, which is exactly the shape a pre-V1.1 client would emit.
#[test]
fn vector_similarity_back_compat_old_payload_without_ef_fields() {
    let bare = Filter::VectorSimilarity {
        field: crate::read::FieldTarget::Source(
            IdPath::new(vec![FieldId::new(10).unwrap()]).unwrap(),
        ),
        query: vec![1.0, 0.0, 0.5],
        k: 10,
        ef_search: None,
        oversample: None,
    };
    let old_bytes = crate::wire::codec::wire_encode(&bare).unwrap();
    // Sanity: the bytes must NOT contain the ef_search / oversample keys.
    let hex: String = old_bytes.iter().map(|b| format!("{:02x}", b)).collect();
    assert!(
        !hex.contains("65665f736561726368"),
        "pre-V1.1 payload must omit ef_search key; bytes={hex}"
    );
    assert!(
        !hex.contains("6f76657273616d706c65"),
        "pre-V1.1 payload must omit oversample key; bytes={hex}"
    );
    // Decode back — both fields default to None.
    let f: Filter = crate::wire::codec::wire_decode(&old_bytes)
        .expect("old numeric VectorSimilarity payload must deserialize");
    match f {
        Filter::VectorSimilarity {
            ef_search,
            oversample,
            ..
        } => {
            assert_eq!(ef_search, None, "missing ef_search must default to None");
            assert_eq!(oversample, None, "missing oversample must default to None");
        }
        other => panic!("expected VectorSimilarity, got {other:?}"),
    }
}

/// V1.1: full round-trip WITH both new fields set.
#[test]
fn vector_similarity_with_ef_and_oversample_round_trip() {
    let f = Filter::VectorSimilarity {
        field: crate::read::FieldTarget::Source(
            IdPath::new(vec![FieldId::new(10).unwrap()]).unwrap(),
        ),
        query: vec![1.0, 0.0],
        k: 5,
        ef_search: Some(400),
        oversample: Some(2.0),
    };
    let bytes = crate::wire::codec::wire_encode(&f).unwrap();
    let f2: Filter = crate::wire::codec::wire_decode(&bytes).unwrap();
    assert_eq!(f, f2);
}

/// V1.1: `skip_serializing_if = "Option::is_none"` means a `None`-field
/// payload emits ZERO bytes for the field — wire identical to pre-V1.1.
#[test]
fn vector_similarity_none_fields_omitted_from_wire() {
    let f = Filter::VectorSimilarity {
        field: crate::read::FieldTarget::Source(
            IdPath::new(vec![FieldId::new(11).unwrap()]).unwrap(),
        ),
        query: vec![0.0],
        k: 1,
        ef_search: None,
        oversample: None,
    };
    let bytes = crate::wire::codec::wire_encode(&f).unwrap();
    let hex: String = bytes.iter().map(|b| format!("{:02x}", b)).collect();
    assert!(
        !hex.contains("65665f736561726368"),
        "ef_search key must not appear when None; bytes={hex}"
    );
    assert!(
        !hex.contains("6f76657273616d706c65"),
        "oversample key must not appear when None; bytes={hex}"
    );
}

#[test]
fn computed_serde_round_trip() {
    let f = Filter::Computed {
        expr_op: "lower".to_string(),
        field: crate::read::FieldTarget::Source(
            IdPath::new(vec![FieldId::new(12).unwrap()]).unwrap(),
        ),
        cmp: "eq".to_string(),
        value: FilterValue::String("alice".into()),
        expr_args: None,
    };
    match &f {
        Filter::Computed {
            expr_op,
            field,
            cmp,
            value,
            expr_args,
        } => {
            assert_eq!(expr_op, "lower");
            assert_eq!(
                field,
                &crate::read::FieldTarget::Source(
                    IdPath::new(vec![FieldId::new(12).unwrap()]).unwrap()
                )
            );
            assert_eq!(cmp, "eq");
            assert_eq!(value, &FilterValue::String("alice".into()));
            assert!(expr_args.is_none());
        }
        _ => panic!("expected Computed"),
    }
    let f2 = roundtrip_filter(&f);
    assert_eq!(f, f2);
}

#[test]
fn existing_eq_still_works() {
    let f = Filter::Eq {
        field: crate::read::FieldTarget::Source(
            IdPath::new(vec![FieldId::new(13).unwrap()]).unwrap(),
        ),
        value: FilterValue::Int(30),
    };
    assert!(matches!(f, Filter::Eq { .. }));
}

#[test]
fn field_refuses_text_map_empty_and_zero_paths() {
    for input in [
        r#"{"op":"eq","field":"id","value":1}"#,
        r#"{"op":"eq","field":{"id":1},"value":1}"#,
        r#"{"op":"eq","field":[],"value":1}"#,
        r#"{"op":"eq","field":[0],"value":1}"#,
    ] {
        assert!(serde_json::from_str::<Filter>(input).is_err(), "{input}");
    }
}

#[test]
fn field_accepts_nested_path_array() {
    let f = Filter::Eq {
        field: crate::read::FieldTarget::Source(
            IdPath::new(vec![FieldId::new(14).unwrap(), FieldId::new(15).unwrap()]).unwrap(),
        ),
        value: FilterValue::String("NY".into()),
    };
    match &f {
        Filter::Eq { field, .. } => assert_eq!(
            field,
            &crate::read::FieldTarget::Source(
                IdPath::new(vec![FieldId::new(14).unwrap(), FieldId::new(15).unwrap()]).unwrap()
            )
        ),
        _ => panic!("expected Eq"),
    }
}

/// `levels` filters deep: `levels - 1` `Not` wrappers around an `IsNull` leaf.
/// The leaf sits at depth `levels` (the root is depth 1).
fn not_chain(levels: usize) -> Filter {
    let mut f = Filter::IsNull {
        field: crate::read::FieldTarget::Source(
            IdPath::new(vec![FieldId::new(16).unwrap()]).unwrap(),
        ),
    };
    for _ in 1..levels {
        f = Filter::Not {
            filter: Box::new(f),
        };
    }
    f
}

#[test]
fn rv_query_types_3bfd1858_depth_cap_accepts_exactly_max() {
    assert!(check_filter_depth(&not_chain(MAX_FILTER_DEPTH)).is_ok());
}

#[test]
fn rv_query_types_3bfd1858_depth_cap_rejects_max_plus_one() {
    assert!(check_filter_depth(&not_chain(MAX_FILTER_DEPTH + 1)).is_err());
}

#[test]
fn deep_filter_rejected_by_depth_check() {
    // Build a deeply nested Not chain: Not(Not(Not(...(Eq)...)))
    let mut f = Filter::Eq {
        field: crate::read::FieldTarget::Source(
            IdPath::new(vec![FieldId::new(16).unwrap()]).unwrap(),
        ),
        value: FilterValue::String("x".into()),
    };
    for _ in 0..100 {
        f = Filter::Not {
            filter: Box::new(f),
        };
    }
    let result = check_filter_depth(&f);
    assert!(result.is_err(), "deeply nested filter should be rejected");
}

/// #<group-12>: `check_filter_depth` used to walk only `And`/`Or`/`Not` —
/// a filter shallow at the `Filter` level (a single `Eq`, depth 1) could
/// smuggle unbounded nesting through its VALUE (`FilterValue::Array`
/// chains, `$cond`, `$expr`, `$fn` args) and sail through untouched, later
/// blowing the stack inside `compile_filter`/`resolve_filter_query`. This
/// asserts the combined Filter+FilterValue walk now bounds the VALUE side
/// too.
#[test]
fn deep_filter_value_array_rejected_by_depth_check() {
    let mut value = FilterValue::Int(0);
    for _ in 0..(MAX_FILTER_DEPTH + 10) {
        value = FilterValue::Array(vec![value]);
    }
    let f = Filter::Eq {
        field: crate::read::FieldTarget::Source(
            IdPath::new(vec![FieldId::new(16).unwrap()]).unwrap(),
        ),
        value,
    };
    assert!(
        check_filter_depth(&f).is_err(),
        "an Eq filter (Filter-level depth 1) whose VALUE is nested far past \
         MAX_FILTER_DEPTH must still be rejected"
    );
}

/// Same mechanism as above, via a `$cond` chain nested in `then` — `$cond`'s
/// `condition` is itself a `Filter`, so this also exercises the
/// Value→Filter edge of the combined walk.
#[test]
fn deep_cond_chain_in_filter_value_rejected_by_depth_check() {
    let mut value = FilterValue::Int(0);
    for _ in 0..(MAX_FILTER_DEPTH + 10) {
        value = FilterValue::Cond {
            cond: Box::new(Cond::new(
                Filter::IsNotNull {
                    field: crate::read::FieldTarget::Source(
                        IdPath::new(vec![FieldId::new(17).unwrap()]).unwrap(),
                    ),
                },
                value,
                FilterValue::Null,
            )),
        };
    }
    let f = Filter::Eq {
        field: crate::read::FieldTarget::Source(
            IdPath::new(vec![FieldId::new(16).unwrap()]).unwrap(),
        ),
        value,
    };
    assert!(
        check_filter_depth(&f).is_err(),
        "a deeply nested $cond chain smuggled through an Eq's VALUE must \
         still be rejected"
    );
}

#[test]
fn normal_filter_depth_passes() {
    let f = Filter::And {
        filters: vec![
            Filter::Eq {
                field: crate::read::FieldTarget::Source(
                    IdPath::new(vec![FieldId::new(8).unwrap()]).unwrap(),
                ),
                value: FilterValue::String("b".into()),
            },
            Filter::Not {
                filter: Box::new(Filter::Eq {
                    field: crate::read::FieldTarget::Source(
                        IdPath::new(vec![FieldId::new(18).unwrap()]).unwrap(),
                    ),
                    value: FilterValue::Int(1),
                }),
            },
        ],
    };
    assert!(check_filter_depth(&f).is_ok());
}
