use crate::batch::{BatchOp, BatchRequest, QueryEntry};
use crate::filter::{Filter, FilterValue};
use crate::read::ReadQuery;
use crate::wire::codec::{wire_decode, wire_encode};
use crate::wire::db_message::DbRequest;
use rmpv::Value as V;
use shamir_collections::TMap;
use shamir_types::types::value::QueryValue;

fn empty_batch() -> BatchRequest {
    BatchRequest {
        id: QueryValue::Null,
        name: None,
        transactional: false,
        isolation: None,
        durability: None,
        index_visibility: None,
        visibility_wait: None,
        queries: TMap::default(),
        return_all: true,
        return_only: None,
        limits: Default::default(),
        interner_epochs: TMap::default(),
        result_encoding: Default::default(),
    }
}

#[test]
fn execute_nested_read_keeps_queryentry_and_readquery_id_namespaces() {
    macro_rules! map { ($($key:expr => $value:expr),* $(,)?) => { V::Map(vec![$((V::from($key), $value)),*]) }; }
    let filter = Filter::And {
        filters: vec![
            Filter::Eq {
                field: vec!["x".into()],
                value: FilterValue::Int(7),
            },
            Filter::Or {
                filters: vec![
                    Filter::IsNull {
                        field: vec!["deleted".into()],
                    },
                    Filter::Like {
                        field: vec!["name".into()],
                        pattern: "%a%".into(),
                    },
                ],
            },
        ],
    };
    let mut batch = empty_batch();
    batch.queries.insert(
        "items".into(),
        QueryEntry {
            op: BatchOp::Read(ReadQuery::new("items").filter(filter)),
            return_result: true,
            after: Vec::new(),
            when: None,
            abort_on_skip: false,
        },
    );
    let request_batch = batch.clone();
    let request = DbRequest::Execute {
        query_version: 0,
        db: "app".into(),
        batch,
    };
    let encoded = wire_encode(&request).expect("encode nested Execute");
    let actual = rmpv::decode::read_value(&mut std::io::Cursor::new(&encoded)).unwrap();
    let eq = map![0u64 => V::Array(vec![V::from("x")]), 1u64 => V::from(7i64)];
    let is_null = map![0u64 => map![0u64 => V::from("deleted")]];
    let like = map![0u64 => map![0u64 => V::from("name")], 1u64 => V::from("%a%")];
    let filter_tree = map![19u64 => map![0u64 => V::Array(vec![eq, map![20u64 => map![0u64 => V::Array(vec![is_null, map![6u64 => like]])]]])]];
    let read = map![0u64 => V::from("items"), 1u64 => map![0u64 => V::Array(vec![V::from(0u64)]), 1u64 => V::Boolean(false)], 2u64 => filter_tree];
    let entry = map![0u64 => map![0u64 => read], 1u64 => V::Boolean(true)];
    let query_entries = map!["items" => entry];
    let batch = map![0u64 => V::Nil, 2u64 => V::Boolean(false), 7u64 => query_entries,
        8u64 => V::Boolean(true), 10u64 => map![], 11u64 => V::Nil, 12u64 => V::Boolean(false)];
    let payload = map![0u64 => V::from(0u64), 1u64 => V::from("app"), 2u64 => batch];
    let expected = map![2u64 => payload];
    assert_eq!(actual, expected);
    let decoded = wire_decode::<DbRequest>(&encoded).unwrap();
    let DbRequest::Execute {
        batch: decoded_batch,
        ..
    } = decoded
    else {
        panic!("expected Execute")
    };
    assert_eq!(
        decoded_batch.queries.get("items"),
        request_batch.queries.get("items")
    );
}

#[test]
fn named_queryentry_and_batchop_remain_flattened() {
    let entry = QueryEntry {
        op: BatchOp::Read(ReadQuery::new("items")),
        return_result: true,
        after: Vec::new(),
        when: None,
        abort_on_skip: false,
    };
    let json = serde_json::to_value(&entry).unwrap();
    assert_eq!(json["from"], "items");
    assert!(json.get("op").is_none());
    let decoded: QueryEntry = serde_json::from_value(json).unwrap();
    assert_eq!(decoded, entry);
    let named = rmp_serde::to_vec_named(&entry).unwrap();
    let decoded: QueryEntry = rmp_serde::from_slice(&named).unwrap();
    assert_eq!(decoded, entry);
    let op = BatchOp::Read(ReadQuery::new("items"));
    let json = serde_json::to_value(&op).unwrap();
    assert_eq!(json["from"], "items");
    assert!(json.get("op").is_none());
    assert_eq!(serde_json::from_value::<BatchOp>(json).unwrap(), op);
    let named = rmp_serde::to_vec_named(&op).unwrap();
    assert_eq!(rmp_serde::from_slice::<BatchOp>(&named).unwrap(), op);

    let mut request = empty_batch();
    request.queries.insert("items".into(), entry);
    let json = serde_json::to_value(&request).unwrap();
    assert_eq!(json["queries"]["items"]["from"], "items");
    let decoded: BatchRequest = serde_json::from_value(json).unwrap();
    assert_eq!(decoded, request);
    let named = rmp_serde::to_vec_named(&request).unwrap();
    let decoded: BatchRequest = rmp_serde::from_slice(&named).unwrap();
    assert_eq!(decoded, request);
}

#[test]
fn ping_wire_uses_declaration_index_and_round_trips() {
    let encoded = wire_encode(&DbRequest::Ping).expect("encode Ping");
    assert_eq!(encoded, [0x81, 0x00, 0xc0]);
    assert!(matches!(
        wire_decode::<DbRequest>(&encoded).expect("decode Ping"),
        DbRequest::Ping
    ));
}

#[test]
fn execute_wire_uses_exact_indexed_envelope_and_payload() {
    let request = DbRequest::Execute {
        query_version: 0,
        db: "app".into(),
        batch: empty_batch(),
    };
    let encoded = wire_encode(&request).expect("encode Execute");
    let actual = rmpv::decode::read_value(&mut std::io::Cursor::new(&encoded))
        .expect("decode MessagePack value");
    let expected = rmpv::Value::Map(vec![(
        rmpv::Value::from(2u64),
        rmpv::Value::Map(vec![
            (rmpv::Value::from(0u64), rmpv::Value::from(0u64)),
            (rmpv::Value::from(1u64), rmpv::Value::from("app")),
            (
                rmpv::Value::from(2u64),
                rmpv::Value::Map(vec![
                    (rmpv::Value::from(0u64), rmpv::Value::Nil),
                    (rmpv::Value::from(1u64), rmpv::Value::Boolean(false)),
                    (rmpv::Value::from(2u64), rmpv::Value::Map(vec![])),
                    (rmpv::Value::from(3u64), rmpv::Value::Boolean(true)),
                    (
                        rmpv::Value::from(4u64),
                        rmpv::Value::Map(vec![
                            (rmpv::Value::from(0u64), rmpv::Value::from(50u64)),
                            (rmpv::Value::from(1u64), rmpv::Value::from(10u64)),
                            (rmpv::Value::from(2u64), rmpv::Value::from(30u64)),
                            (rmpv::Value::from(3u64), rmpv::Value::from(10_485_760u64)),
                            (rmpv::Value::from(4u64), rmpv::Value::from(4u64)),
                            (rmpv::Value::from(5u64), rmpv::Value::from(1_000u64)),
                            (rmpv::Value::from(6u64), rmpv::Value::from(10_000u64)),
                            (rmpv::Value::from(7u64), rmpv::Value::from(1_000_000u64)),
                            (rmpv::Value::from(8u64), rmpv::Value::from(100_000u64)),
                            (rmpv::Value::from(9u64), rmpv::Value::from(1_000_000u64)),
                        ]),
                    ),
                    (rmpv::Value::from(12u64), rmpv::Value::from(0u64)),
                ]),
            ),
        ]),
    )]);
    assert_eq!(actual, expected);
}

#[test]
fn execute_wire_decode_rejects_malformed_nested_filter_id_shapes() {
    macro_rules! map { ($($key:expr => $value:expr),* $(,)?) => { rmpv::Value::Map(vec![$((rmpv::Value::from($key), $value)),*]) }; }

    let request_tree = |filter: rmpv::Value| {
        let read = map![0u64 => rmpv::Value::from("items"), 1u64 => map![0u64 => rmpv::Value::Array(vec![rmpv::Value::from(0u64)]), 1u64 => rmpv::Value::Boolean(false)], 2u64 => filter];
        let entry = map![0u64 => map![0u64 => read], 1u64 => rmpv::Value::Boolean(true)];
        let batch = map![0u64 => rmpv::Value::Nil, 2u64 => rmpv::Value::Boolean(false),
            7u64 => map!["items" => entry], 8u64 => rmpv::Value::Boolean(true),
            10u64 => map![], 11u64 => rmpv::Value::Nil, 12u64 => rmpv::Value::Boolean(false)];
        map![2u64 => map![0u64 => rmpv::Value::from(0u64), 1u64 => rmpv::Value::from("app"), 2u64 => batch]]
    };
    let eq_body = || map![0u64 => rmpv::Value::Array(vec![rmpv::Value::from("x")]), 1u64 => rmpv::Value::from(7i64)];
    let filter_eq = || map![0u64 => eq_body()];
    let encoded_tree = |tree: rmpv::Value| {
        let mut bytes = Vec::new();
        rmpv::encode::write_value(&mut bytes, &tree).expect("encode wire fixture");
        bytes
    };
    let refuses = |tree: rmpv::Value| {
        let bytes = encoded_tree(tree);
        assert!(
            wire_decode::<DbRequest>(&bytes).is_err(),
            "accepted malformed tree"
        );
    };

    let valid = encoded_tree(request_tree(filter_eq()));
    let decoded =
        wire_decode::<DbRequest>(&valid).expect("valid nested ReadQuery/SelectItem::All decode");
    assert!(matches!(decoded, DbRequest::Execute { .. }));

    refuses(request_tree(map![0u64 => eq_body(), 0u64 => eq_body()]));
    refuses(request_tree(map![0u64 => rmpv::Value::from("not a map")]));
    refuses(request_tree(map![99u64 => eq_body()]));
    refuses(request_tree(map!["eq" => eq_body()]));
    refuses(request_tree(map![0u64 => rmpv::Value::from("execute")]));
    refuses(map![0u64 => rmpv::Value::from("execute")]);

    // Preserve the signed-integer marker for a numerically valid variant ID (0).
    let mut signed_variant_key = valid;
    let key_offset = signed_variant_key
        .windows(4)
        .position(|bytes| bytes == [0x02, 0x81, 0x00, 0x82])
        .map(|offset| offset + 2)
        .expect("Filter variant map marker");
    signed_variant_key.splice(key_offset..key_offset + 1, [0xd0, 0x00]);
    assert!(wire_decode::<DbRequest>(&signed_variant_key).is_err());
}

#[test]
fn execute_wire_decode_defaults_omitted_query_version() {
    let wire = rmpv::Value::Map(vec![(
        rmpv::Value::from(2u64),
        rmpv::Value::Map(vec![
            (rmpv::Value::from(1u64), rmpv::Value::from("app")),
            (
                rmpv::Value::from(2u64),
                rmpv::Value::Map(vec![
                    (rmpv::Value::from(0u64), rmpv::Value::Nil),
                    (rmpv::Value::from(7u64), rmpv::Value::Map(vec![])),
                ]),
            ),
        ]),
    )]);
    let mut bytes = Vec::new();
    rmpv::encode::write_value(&mut bytes, &wire).expect("encode fixture");
    let decoded = wire_decode::<DbRequest>(&bytes).expect("decode Execute without version");
    assert!(matches!(decoded, DbRequest::Execute { query_version: 0, db, .. } if db == "app"));
}

#[test]
fn execute_wire_rejects_invalid_root_shapes() {
    let invalid = [
        rmpv::Value::Map(vec![(rmpv::Value::from(1u64), rmpv::Value::Nil)]),
        rmpv::Value::Map(vec![(rmpv::Value::from(3u64), rmpv::Value::Nil)]),
        rmpv::Value::Map(vec![(rmpv::Value::from("ping"), rmpv::Value::Nil)]),
        rmpv::Value::Map(vec![
            (rmpv::Value::from(0u64), rmpv::Value::Nil),
            (rmpv::Value::from(0u64), rmpv::Value::Nil),
        ]),
        rmpv::Value::from(0u64),
        rmpv::Value::Map(vec![(rmpv::Value::from(-1i64), rmpv::Value::Nil)]),
        rmpv::Value::Map(vec![(rmpv::Value::from("op"), rmpv::Value::from("ping"))]),
    ];
    for value in invalid {
        let mut bytes = Vec::new();
        rmpv::encode::write_value(&mut bytes, &value).expect("encode invalid fixture");
        assert!(
            wire_decode::<DbRequest>(&bytes).is_err(),
            "accepted {value:?}"
        );
    }
}
