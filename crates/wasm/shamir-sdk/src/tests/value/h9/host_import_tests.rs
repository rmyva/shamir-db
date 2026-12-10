use crate::error::ErrorKind;
use crate::host_imports::{with_native_imports, NativeReply};
use crate::{Db, Value};
#[cfg(feature = "query-builder")]
use shamir_query_builder::query::Query;
#[cfg(feature = "query-builder")]
use shamir_query_types::batch::BatchResponse;
#[cfg(feature = "query-builder")]
use shamir_query_types::read::{QueryRecord, QueryResult};
#[cfg(feature = "query-builder")]
use shamir_types::types::common::new_map;
#[cfg(feature = "query-builder")]
use shamir_types::types::value::QueryValue;

fn packed(value: Value) -> NativeReply {
    NativeReply::Packed(1, rmp_serde::to_vec(&value).unwrap())
}

#[test]
fn rv_sdk_b5acd67d_host_imports_preserve_exact_table_values_and_filter() {
    let row = Value::Map(vec![("id".into(), Value::Int(1))]);
    let query_result = vec![row.clone()];
    let filter = Value::Map(vec![("active".into(), Value::Bool(true))]);
    let expected_filter = filter.clone();
    let expected_row = row.clone();
    let expected_query_result = query_result.clone();
    with_native_imports(
        move |operation, table, request| {
            assert_eq!(table, "items");
            match operation {
                "db_get" => {
                    assert_eq!(
                        rmp_serde::from_slice::<Value>(request).unwrap(),
                        Value::Int(1)
                    );
                    packed(expected_row.clone())
                }
                "db_insert" => packed(Value::Map(vec![
                    ("id".into(), Value::Int(2)),
                    ("name".into(), Value::Str("stored".into())),
                ])),
                "db_query" => {
                    assert_eq!(
                        rmp_serde::from_slice::<Value>(request).unwrap(),
                        expected_filter
                    );
                    packed(Value::List(expected_query_result.clone()))
                }
                _ => panic!("unexpected import: {operation}"),
            }
        },
        || {
            let table = Db::new().table("items");
            assert_eq!(table.get(Value::Int(1)).unwrap(), Some(row));
            assert_eq!(
                table.insert(Value::Map(vec![])).unwrap(),
                Value::Map(vec![
                    ("id".into(), Value::Int(2)),
                    ("name".into(), Value::Str("stored".into())),
                ])
            );
            assert_eq!(table.query(Some(filter)).unwrap(), query_result);
        },
    );
}

#[test]
fn rv_sdk_b5acd67d_host_imports_return_none_for_missing_get() {
    with_native_imports(
        |operation, table, request| {
            assert_eq!(operation, "db_get");
            assert_eq!(table, "items");
            assert_eq!(
                rmp_serde::from_slice::<Value>(request).unwrap(),
                Value::Int(404)
            );
            NativeReply::Packed(0, vec![])
        },
        || assert_eq!(Db::new().table("items").get(Value::Int(404)).unwrap(), None),
    );
}

#[test]
fn rv_sdk_6d2497ca_host_imports_classify_null_insert_and_non_list_query() {
    with_native_imports(
        |operation, _, _| {
            assert_eq!(operation, "db_insert");
            packed(Value::Null)
        },
        || {
            let error = Db::new()
                .table("items")
                .insert(Value::Map(vec![]))
                .unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Codec);
            assert_eq!(error.message(), "db_insert returned null");
        },
    );
    with_native_imports(
        |operation, _, _| {
            assert_eq!(operation, "db_query");
            packed(Value::Int(7))
        },
        || {
            let error = Db::new().table("items").query(None).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Codec);
            assert_eq!(
                error.message(),
                "db_query returned an unexpected response shape"
            );
        },
    );
}

#[test]
fn rv_sdk_6d2497ca_host_imports_classify_missing_insert_and_query_results() {
    with_native_imports(
        |operation, _, _| {
            assert_eq!(operation, "db_insert");
            NativeReply::Packed(0, vec![])
        },
        || {
            assert_eq!(
                Db::new()
                    .table("items")
                    .insert(Value::Map(vec![]))
                    .unwrap_err()
                    .kind(),
                ErrorKind::Host
            )
        },
    );
    with_native_imports(
        |operation, _, _| {
            assert_eq!(operation, "db_query");
            NativeReply::Packed(0, vec![])
        },
        || {
            assert_eq!(
                Db::new().table("items").query(None).unwrap_err().kind(),
                ErrorKind::Host
            )
        },
    );
}

#[cfg(feature = "query-builder")]
const NAMED_BATCH_RESPONSE: &[u8] = &[
    0x84, 0xa2, b'i', b'd', 0xa1, b'q', 0xa7, b'r', b'e', b's', b'u', b'l', b't', b's', 0x81, 0xa4,
    b'r', b'o', b'w', b's', 0x81, 0xa7, b'r', b'e', b'c', b'o', b'r', b'd', b's', 0x91, 0x82, 0xa2,
    b'i', b'd', 0x29, 0xa5, b'l', b'a', b'b', b'e', b'l', 0xa6, b'l', b'e', b'g', b'a', b'c', b'y',
    0xae, b'e', b'x', b'e', b'c', b'u', b't', b'i', b'o', b'n', b'_', b'p', b'l', b'a', b'n', 0x91,
    0x91, 0xa4, b'r', b'o', b'w', b's', 0xd9, 0x11, b'e', b'x', b'e', b'c', b'u', b't', b'i', b'o',
    b'n', b'_', b't', b'i', b'm', b'e', b'_', b'u', b's', 0x07,
];

#[cfg(feature = "query-builder")]
#[test]
fn named_batch_response_with_populated_record_decodes_through_sdk_execute() {
    let mut batch = shamir_query_builder::batch::Batch::new();
    batch.id("q");
    batch.query("rows", Query::from("items"));
    let named_response = NAMED_BATCH_RESPONSE.to_vec();
    let expected = populated_batch_response();
    with_native_imports(
        move |operation, table, request| {
            assert_eq!(operation, "db_execute");
            assert_eq!(table, "");
            let decoded: shamir_query_builder::BatchRequest =
                rmp_serde::from_slice(request).expect("decode guest named request");
            assert_eq!(decoded.id, "q");
            assert!(decoded.queries.contains_key("rows"));
            assert!(
                request
                    .windows(3)
                    .any(|window| window == [0xa2, b'i', b'd']),
                "request carries the named id field"
            );
            assert!(
                request
                    .windows(8)
                    .any(|window| { window == [0xa7, b'q', b'u', b'e', b'r', b'i', b'e', b's'] }),
                "request carries the named queries field"
            );
            NativeReply::Raw(named_response.clone())
        },
        || {
            let got = Db::new().execute(&batch).expect("named response accepted");
            assert_eq!(got.id, expected.id);
            let records = &got.results["rows"].records;
            assert_eq!(records.len(), 1);
            assert_eq!(records[0].get_value_i64("id"), Some(41));
            assert_eq!(records[0].get_value_str("label"), Some("legacy"));
            assert_eq!(got.execution_plan, expected.execution_plan);
            assert_eq!(got.execution_time_us, expected.execution_time_us);
            let encoded = crate::__rt::encode_value(&Value::Int(1)).expect("legacy value encode");
            assert_eq!(
                encoded,
                [0x01],
                "ordinary guest Value wire bytes stay unchanged"
            );
        },
    );
}

#[cfg(feature = "query-builder")]
#[test]
fn rv_sdk_6d2497ca_execute_classifies_malformed_and_empty_host_responses() {
    let mut batch = shamir_query_builder::batch::Batch::new();
    batch.id("q");
    batch.query("rows", Query::from("items"));
    with_native_imports(
        |operation, _, _| {
            assert_eq!(operation, "db_execute");
            NativeReply::Raw(vec![0x81, 0xa1])
        },
        || {
            assert_eq!(
                Db::new().execute(&batch).unwrap_err().kind(),
                ErrorKind::Codec
            )
        },
    );
    with_native_imports(
        |operation, _, _| {
            assert_eq!(operation, "db_execute");
            NativeReply::Raw(vec![])
        },
        || {
            assert_eq!(
                Db::new().execute(&batch).unwrap_err().kind(),
                ErrorKind::Host
            )
        },
    );
}

#[cfg(feature = "query-builder")]
fn populated_batch_response() -> shamir_query_builder::BatchResponse {
    let record = QueryValue::Map({
        let mut fields = new_map();
        fields.insert("id".into(), QueryValue::Int(41));
        fields.insert("label".into(), QueryValue::Str("legacy".into()));
        fields
    });
    let mut results = new_map();
    results.insert(
        "rows".into(),
        QueryResult::records_only(vec![QueryRecord::Direct(record)]),
    );
    BatchResponse {
        id: QueryValue::Str("q".into()),
        results,
        execution_plan: vec![vec!["rows".into()]],
        edge_provenance: new_map(),
        execution_time_us: 7,
        transaction: None,
        interner_delta: new_map(),
    }
}
