//! Class-(a) Call result map projection: `DVal::Map` keys (field ids)
//! translate back to spellings through the producing repo's delivered
//! dictionary; a missing id triggers ONE refresh of that repo and a retry
//! of the decode, otherwise a typed failure (§B.4). Absent and present-nil
//! remain distinct, nested maps in arrays recurse.

use std::future::Future;
use std::time::Duration;

use shamir_collections::{new_map, TMap};
use shamir_connect::common::envelope::ResponseEnvelope;
use shamir_connect::common::wire::RepoDictionarySnapshot;
use shamir_query_builder::FilterValue;
use shamir_query_types::admin::{DictionaryDumpReceipt, DictionaryReceipt};
use shamir_query_types::batch::{BatchOp, BatchResponse};
use shamir_query_types::read::query_result::{QueryResult, QueryResultValue};
use shamir_query_types::read::{FieldId, OpSlot, QueryRecord, TypedReplyDto};
use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_types::wire::{DbRequest, DbResponse, WireFault, WireFaultCode};
use shamir_query_types::write::DVal;
use shamir_transport_tcp::framing::{read_frame, write_frame, MAX_FRAME_SIZE_DEFAULT};
use shamir_types::types::value::QueryValue;

use crate::client::LifecycleHooks;
use crate::client::TestRequestFrame;
use crate::{Client, ClientError};

const DB: &str = "db";
const REPO: &str = "repo";
const INC: [u8; 16] = [9; 16];
const INC2: [u8; 16] = [10; 16];
const PEER_BUDGET: Duration = Duration::from_secs(10);

async fn await_bounded<F: Future>(future: F) -> F::Output {
    tokio::time::timeout(PEER_BUDGET, future)
        .await
        .expect("bounded await must resolve")
}

fn client_for_test() -> (Client, tokio::io::DuplexStream, tokio::io::DuplexStream) {
    let (client_to_server, server_reader) = tokio::io::duplex(64 * 1024);
    let (server_writer, client_reader) = tokio::io::duplex(64 * 1024);
    let client = Client::for_test(client_reader, client_to_server, LifecycleHooks::default());
    (client, server_reader, server_writer)
}

fn seed_dictionary(client: &Client, entries: &[(u64, &str)], watermark: u64) {
    client
        .dictionary_cache()
        .apply_snapshots(&[RepoDictionarySnapshot {
            database: DB.to_owned(),
            repo: REPO.to_owned(),
            incarnation: INC,
            watermark,
            complete: true,
            entries: entries
                .iter()
                .map(|(id, name)| (*id, (*name).to_owned()))
                .collect(),
        }])
        .expect("fixture snapshot applies");
}

async fn read_execute(reader: &mut tokio::io::DuplexStream) -> (Option<u32>, OpSlot, BatchOp) {
    let frame = read_frame(reader, MAX_FRAME_SIZE_DEFAULT)
        .await
        .expect("request frame");
    let env = TestRequestFrame::from_msgpack(&frame).expect("request envelope");
    let request: DbRequest = wire_decode(&env.req).expect("numeric DbRequest");
    let DbRequest::Execute { batch, .. } = request else {
        panic!("expected DbRequest::Execute");
    };
    assert_eq!(batch.queries.len(), 1, "single-op batch");
    let (slot, entry) = batch.queries.iter().next().expect("single query entry");
    (env.request_id, *slot, entry.op.clone())
}

async fn respond(writer: &mut tokio::io::DuplexStream, rid: Option<u32>, response: &DbResponse) {
    let payload = wire_encode(response).expect("numeric DbResponse");
    let envelope = ResponseEnvelope::ok(rid, payload);
    write_frame(writer, &envelope.to_msgpack().expect("envelope"))
        .await
        .expect("write response frame");
}

fn batch_response(slot: OpSlot, result: QueryResult) -> DbResponse {
    let mut results = new_map();
    results.insert(slot, result);
    DbResponse::Batch {
        response: BatchResponse::default()
            .with_id(0)
            .with_results(results)
            .with_execution_plan(Vec::new())
            .with_edge_provenance(new_map())
            .with_execution_time_us(0)
            .with_transaction(None)
            .with_interner_delta(new_map()),
    }
}

fn call_response(slot: OpSlot, value: DVal) -> DbResponse {
    batch_response(
        slot,
        QueryResult::default().set_value(Some(QueryResultValue::Call(value))),
    )
}

fn dump_response(slot: OpSlot, watermark: u64, entries: &[(u64, &str)]) -> DbResponse {
    dump_response_with_incarnation(slot, watermark, entries, INC)
}

fn dump_response_with_incarnation(
    slot: OpSlot,
    watermark: u64,
    entries: &[(u64, &str)],
    incarnation: [u8; 16],
) -> DbResponse {
    batch_response(
        slot,
        QueryResult::default().with_records(vec![QueryRecord::TypedReply(Box::new(
            TypedReplyDto::DictionaryReceipt(DictionaryReceipt::Dump(DictionaryDumpReceipt {
                incarnation,
                watermark,
                entries: entries
                    .iter()
                    .map(|(id, name)| (*id, (*name).to_owned()))
                    .collect(),
            })),
        ))]),
    )
}

fn field(id: u64) -> FieldId {
    FieldId::new(id).expect("nonzero fixture field id")
}

#[tokio::test]
async fn call_does_not_retry_an_inner_dictionary_refusal() {
    let (client, mut reader, mut writer) = client_for_test();
    seed_dictionary(&client, &[(1, "city")], 1);

    let peer = tokio::spawn(async move {
        let (rid, _slot, op) = read_execute(&mut reader).await;
        assert!(matches!(op, BatchOp::Call(_)));
        respond(
            &mut writer,
            rid,
            &DbResponse::Error {
                fault: Box::new(WireFault::code(WireFaultCode::InvalidRequest)),
            },
        )
        .await;
        assert!(
            tokio::time::timeout(
                Duration::from_millis(200),
                read_frame(&mut reader, MAX_FRAME_SIZE_DEFAULT),
            )
            .await
            .is_err(),
            "an inner function refusal must not trigger a retry"
        );
    });

    let error = await_bounded(client.call(DB, REPO, "f", Vec::<FilterValue>::new()))
        .await
        .expect_err("the inner dictionary refusal has an unknown outcome");
    peer.await.expect("peer task");
    assert!(error.is_outcome_unknown(), "{error}");
    assert!(!error.is_retryable(), "{error}");
}

#[tokio::test]
async fn call_retries_an_outer_dictionary_fence_after_a_different_incarnation_is_dumped() {
    let (client, mut reader, mut writer) = client_for_test();
    seed_dictionary(&client, &[(1, "city")], 1);

    let peer = tokio::spawn(async move {
        let (rid, _slot, op) = read_execute(&mut reader).await;
        assert!(matches!(op, BatchOp::Call(_)));
        respond(
            &mut writer,
            rid,
            &DbResponse::Error {
                fault: Box::new(WireFault {
                    repo: Some(0),
                    ..WireFault::code(WireFaultCode::DictionaryMismatch)
                }),
            },
        )
        .await;

        let (rid, slot, op) = read_execute(&mut reader).await;
        assert!(matches!(op, BatchOp::InternerDump(_)));
        respond(
            &mut writer,
            rid,
            &dump_response_with_incarnation(slot, 1, &[(1, "city")], INC2),
        )
        .await;

        let (rid, slot, op) = read_execute(&mut reader).await;
        assert!(matches!(op, BatchOp::Call(_)));
        respond(&mut writer, rid, &call_response(slot, DVal::Null)).await;
    });

    let value = await_bounded(client.call(DB, REPO, "f", Vec::<FilterValue>::new()))
        .await
        .expect("the stale outer fence is refreshed and retried");
    peer.await.expect("peer task");
    assert_eq!(value, QueryValue::Null);
}

#[tokio::test]
async fn call_projects_map_keys_through_delivered_dictionary() {
    let (client, mut reader, mut writer) = client_for_test();
    seed_dictionary(&client, &[(1, "city"), (2, "tags")], 2);

    let mut inner = TMap::default();
    inner.insert(field(2), DVal::Null);
    let mut fields = TMap::default();
    fields.insert(field(1), DVal::Int(5));
    fields.insert(field(2), DVal::Array(vec![DVal::Map(inner)]));
    let dval = DVal::Map(fields);

    let peer = tokio::spawn(async move {
        let (rid, slot, op) = read_execute(&mut reader).await;
        let BatchOp::Call(call) = &op else {
            panic!("expected Call op, got {op:?}");
        };
        assert_eq!(call.call, "f");
        assert_eq!(call.repo, REPO);
        respond(&mut writer, rid, &call_response(slot, dval)).await;
    });

    let value = await_bounded(client.call(DB, REPO, "f", Vec::<FilterValue>::new()))
        .await
        .expect("Call result projects");
    peer.await.expect("peer task");

    let QueryValue::Map(map) = value else {
        panic!("expected a map projection");
    };
    assert_eq!(map.get("city"), Some(&QueryValue::Int(5)));
    let Some(QueryValue::List(items)) = map.get("tags") else {
        panic!("expected nested array");
    };
    let QueryValue::Map(nested) = &items[0] else {
        panic!("expected nested map");
    };
    assert_eq!(nested.get("tags"), Some(&QueryValue::Null));
}

#[tokio::test]
async fn call_missing_id_triggers_one_refresh_and_retry() {
    let (client, mut reader, mut writer) = client_for_test();
    seed_dictionary(&client, &[(1, "city")], 1);

    let mut fields = TMap::default();
    fields.insert(field(1), DVal::Int(5));
    fields.insert(field(2), DVal::String("late".into()));
    let dval = DVal::Map(fields);

    let peer = tokio::spawn(async move {
        let (rid, slot, op) = read_execute(&mut reader).await;
        assert!(matches!(op, BatchOp::Call(_)));
        respond(&mut writer, rid, &call_response(slot, dval)).await;

        let (rid, slot, op) = read_execute(&mut reader).await;
        assert!(matches!(op, BatchOp::InternerDump(_)), "one refresh only");
        respond(
            &mut writer,
            rid,
            &dump_response(slot, 2, &[(1, "city"), (2, "tier")]),
        )
        .await;

        assert!(
            tokio::time::timeout(
                Duration::from_millis(200),
                read_frame(&mut reader, MAX_FRAME_SIZE_DEFAULT),
            )
            .await
            .is_err(),
            "no second refresh request may be sent"
        );
    });

    let value = await_bounded(client.call(DB, REPO, "f", Vec::<FilterValue>::new()))
        .await
        .expect("one refresh resolves the missing id");
    peer.await.expect("peer task");

    let QueryValue::Map(map) = value else {
        panic!("expected a map projection");
    };
    assert_eq!(map.get("city"), Some(&QueryValue::Int(5)));
    assert_eq!(map.get("tier"), Some(&QueryValue::Str("late".into())));
}

#[tokio::test]
async fn call_persistent_missing_id_fails_after_one_refresh() {
    let (client, mut reader, mut writer) = client_for_test();
    seed_dictionary(&client, &[(1, "city")], 1);

    let mut fields = TMap::default();
    fields.insert(field(1), DVal::Int(5));
    fields.insert(field(5), DVal::Int(7));
    let dval = DVal::Map(fields);

    let peer = tokio::spawn(async move {
        let (rid, slot, op) = read_execute(&mut reader).await;
        assert!(matches!(op, BatchOp::Call(_)));
        respond(&mut writer, rid, &call_response(slot, dval)).await;

        let (rid, slot, op) = read_execute(&mut reader).await;
        assert!(matches!(op, BatchOp::InternerDump(_)), "one refresh only");
        respond(&mut writer, rid, &dump_response(slot, 1, &[(1, "city")])).await;

        assert!(
            tokio::time::timeout(
                Duration::from_millis(200),
                read_frame(&mut reader, MAX_FRAME_SIZE_DEFAULT),
            )
            .await
            .is_err(),
            "no second refresh request may be sent"
        );
    });

    let error = await_bounded(client.call(DB, REPO, "f", Vec::<FilterValue>::new()))
        .await
        .expect_err("a persistent miss fails closed");
    peer.await.expect("peer task");
    let message = error.to_string();
    assert!(
        message.contains("field id 5") && message.contains("after one refresh"),
        "{message}"
    );
}

#[tokio::test]
async fn call_result_keeps_absent_versus_present_nil() {
    let (client, _reader, _writer) = client_for_test();

    let absent = await_bounded(client.decode_call_result(DB, REPO, &QueryResult::default()))
        .await
        .expect("absent value is not an error");
    assert_eq!(absent, None, "an absent value stays absent");

    let present_nil = QueryResult::default().set_value(Some(QueryResultValue::Call(DVal::Null)));
    let decoded = await_bounded(client.decode_call_result(DB, REPO, &present_nil))
        .await
        .expect("present nil decodes");
    assert_eq!(decoded, Some(QueryValue::Null));

    let scalar = QueryResult::default().set_value(Some(QueryResultValue::Call(DVal::Int(9))));
    let decoded = await_bounded(client.decode_call_result(DB, REPO, &scalar))
        .await
        .expect("scalar decodes");
    assert_eq!(decoded, Some(QueryValue::Int(9)));
}

#[tokio::test]
async fn call_result_refuses_non_call_and_unsupported_nodes() {
    let (client, _reader, _writer) = client_for_test();

    let wrong_kind = QueryResult::default().set_value(Some(QueryResultValue::Loop(Vec::new())));
    let error = await_bounded(client.decode_call_result(DB, REPO, &wrong_kind))
        .await
        .expect_err("a loop value is not a Call result");
    assert!(error.to_string().contains("not a Call value"), "{error}");

    let reflective = DVal::ReflectiveKey {
        scope: 0,
        field: field(1),
    };
    let error = await_bounded(client.decode_call_value(DB, REPO, &reflective))
        .await
        .expect_err("a reflective key has no Call value form");
    assert!(
        error.to_string().contains("executable or reflective node"),
        "{error}"
    );
}

#[tokio::test]
async fn call_refuses_a_result_without_a_value() {
    let (client, mut reader, mut writer) = client_for_test();
    let peer = tokio::spawn(async move {
        let (rid, slot, _op) = read_execute(&mut reader).await;
        respond(
            &mut writer,
            rid,
            &batch_response(slot, QueryResult::default()),
        )
        .await;
    });
    let error = await_bounded(client.call(DB, REPO, "f", Vec::<FilterValue>::new()))
        .await
        .expect_err("a Call result without a value refuses");
    peer.await.expect("peer task");
    assert!(matches!(&error, ClientError::Protocol(_)));
    assert!(error.to_string().contains("carries no value"), "{error}");
}
