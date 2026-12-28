//! Client de-intern refresh tests: numeric `QueryRecord::Full` rows and
//! cursor pages resolve unknown field ids through ONE dictionary refresh per
//! repo; a still-unknown id after that refresh is refused with a typed
//! protocol error naming the id; a cursor page after dictionary growth
//! refreshes once.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use futures::StreamExt;
use shamir_collections::{new_map, TMap};
use shamir_connect::common::envelope::ResponseEnvelope;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::dict::{DictError, FieldResolver};
use shamir_query_builder::query::Query;
use shamir_query_builder::write::doc;
use shamir_query_types::admin::{DictionaryDumpReceipt, DictionaryReceipt};
use shamir_query_types::batch::{BatchOp, BatchResponse};
use shamir_query_types::read::{
    FieldId, OpSlot, QueryRecord, QueryResult, ScopeTable, TypedReplyDto,
};
use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_types::wire::{CursorId, DbRequest, DbResponse};
use shamir_query_types::write::DVal;
use shamir_transport_tcp::framing::{read_frame, write_frame, MAX_FRAME_SIZE_DEFAULT};
use shamir_types::types::value::Value;
use tokio::io::{duplex, split};

use crate::client::LifecycleHooks;
use crate::client::TestRequestFrame;
use crate::error::ClientError;
use crate::Client;

const DB: &str = "db";
const REPO: &str = "main";
const INC: [u8; 16] = [7; 16];

/// Always-resolving dictionary scope for lowering the fixture request.
struct FixtureDict;

impl FieldResolver for FixtureDict {
    fn field(&self, name: &str) -> Result<FieldId, DictError> {
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for byte in name.bytes() {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        FieldId::new(hash).ok_or(DictError::InvalidFieldId(hash))
    }
}

fn full_row(id: u64, value: i64) -> QueryRecord {
    let mut map = TMap::default();
    map.insert(
        FieldId::new(id).expect("nonzero fixture id"),
        DVal::Int(value),
    );
    QueryRecord::dml_output(DVal::Map(map), None).expect("literal id-keyed row")
}

fn dump_record(watermark: u64, entries: &[(u64, &str)]) -> QueryRecord {
    QueryRecord::TypedReply(Box::new(TypedReplyDto::DictionaryReceipt(
        DictionaryReceipt::Dump(DictionaryDumpReceipt {
            incarnation: INC,
            watermark,
            entries: entries
                .iter()
                .map(|(id, name)| (*id, (*name).to_owned()))
                .collect(),
        }),
    )))
}

fn batch_response(slot: OpSlot, records: Vec<QueryRecord>) -> DbResponse {
    let mut results = new_map();
    results.insert(slot, QueryResult::records_only(records));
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

async fn write_reply(
    writer: &mut tokio::io::DuplexStream,
    request_id: Option<u32>,
    response: &DbResponse,
) {
    let payload = wire_encode(response).expect("encode response");
    let envelope = ResponseEnvelope::ok(request_id, payload);
    write_frame(writer, &envelope.to_msgpack().expect("encode envelope"))
        .await
        .expect("write reply");
}

fn insert_batch() -> shamir_query_types::batch::BatchRequest {
    let scope = FixtureDict;
    let mut batch = Batch::new();
    batch
        .try_insert(
            "a",
            shamir_query_builder::write::Insert::with_repo(REPO, "items")
                .row(doc().set_dval("qty", DVal::Int(42))),
            &scope,
        )
        .expect("insert lowers through the fixture dictionary");
    batch.build()
}

fn client_with_pipes() -> (
    Client,
    tokio::io::DuplexStream,
    tokio::io::DuplexStream,
    tokio::io::ReadHalf<tokio::io::DuplexStream>,
    tokio::io::WriteHalf<tokio::io::DuplexStream>,
) {
    let (c2s_client, c2s_server) = duplex(64 * 1024);
    let (s2c_server, c2s_client_reader) = duplex(64 * 1024);
    let (client_reader, server_write) = split(c2s_client_reader);
    let (client_read, client_writer) = split(c2s_client);
    let client = Client::for_test(client_reader, client_writer, LifecycleHooks::default());
    client.set_server_query_version_for_test(2);
    (client, c2s_server, s2c_server, client_read, server_write)
}

#[tokio::test]
async fn unknown_id_triggers_exactly_one_refresh_and_succeeds() {
    let (client, mut c2s_server, mut s2c_server, client_read, server_write) = client_with_pipes();
    let dumps = Arc::new(AtomicUsize::new(0));
    let server_dumps = Arc::clone(&dumps);
    let server = tokio::spawn(async move {
        while let Ok(frame) = read_frame(&mut c2s_server, MAX_FRAME_SIZE_DEFAULT).await {
            let env = TestRequestFrame::from_msgpack(&frame).expect("request envelope");
            let req: DbRequest = wire_decode(&env.req).expect("decode request");
            let DbRequest::Execute { batch, .. } = req else {
                panic!("expected Execute request");
            };
            let dump_slot = batch.queries.iter().find_map(|(slot, entry)| {
                matches!(entry.op, BatchOp::InternerDump(_)).then_some(*slot)
            });
            let response = if let Some(slot) = dump_slot {
                server_dumps.fetch_add(1, Ordering::SeqCst);
                batch_response(slot, vec![dump_record(0, &[(7, "qty")])])
            } else {
                batch_response(OpSlot(0), vec![full_row(7, 42)])
            };
            write_reply(&mut s2c_server, env.request_id, &response).await;
        }
    });

    let response = client
        .execute_with_touch(DB, insert_batch())
        .await
        .expect("unknown id refreshes once then de-interns");
    let row = response
        .results
        .get(&OpSlot(0))
        .expect("slot 0 result")
        .records[0]
        .as_value();
    assert_eq!(row.get("qty"), Some(&Value::Int(42)));
    assert_eq!(
        dumps.load(Ordering::SeqCst),
        1,
        "exactly one dictionary refresh"
    );
    assert_eq!(client.resolve_field(DB, REPO, "qty"), Some(7));

    drop(client);
    drop(client_read);
    drop(server_write);
    server.await.expect("emulated server task panicked");
}

#[tokio::test]
async fn still_unknown_id_after_refresh_is_refused_naming_the_id() {
    let (client, mut c2s_server, mut s2c_server, client_read, server_write) = client_with_pipes();
    let dumps = Arc::new(AtomicUsize::new(0));
    let server_dumps = Arc::clone(&dumps);
    let server = tokio::spawn(async move {
        while let Ok(frame) = read_frame(&mut c2s_server, MAX_FRAME_SIZE_DEFAULT).await {
            let env = TestRequestFrame::from_msgpack(&frame).expect("request envelope");
            let req: DbRequest = wire_decode(&env.req).expect("decode request");
            let DbRequest::Execute { batch, .. } = req else {
                panic!("expected Execute request");
            };
            let dump_slot = batch.queries.iter().find_map(|(slot, entry)| {
                matches!(entry.op, BatchOp::InternerDump(_)).then_some(*slot)
            });
            let response = if let Some(slot) = dump_slot {
                server_dumps.fetch_add(1, Ordering::SeqCst);
                batch_response(slot, vec![dump_record(1, &[(1, "other")])])
            } else {
                batch_response(OpSlot(0), vec![full_row(9, 42)])
            };
            write_reply(&mut s2c_server, env.request_id, &response).await;
        }
    });

    let result = client.execute_with_touch(DB, insert_batch()).await;
    match result {
        Err(ClientError::Protocol(message)) => {
            assert!(
                message.contains('9'),
                "refusal must name the still-unknown id: {message}"
            );
            assert!(message.contains("after one refresh"), "{message}");
        }
        other => panic!("expected typed protocol refusal, got {other:?}"),
    }
    assert_eq!(
        dumps.load(Ordering::SeqCst),
        1,
        "a missing id after the one refresh must not loop"
    );

    drop(client);
    drop(client_read);
    drop(server_write);
    server.await.expect("emulated server task panicked");
}

#[tokio::test]
async fn cursor_pages_deintern_through_the_repo_dictionary() {
    let (client, mut c2s_server, mut s2c_server, client_read, server_write) = client_with_pipes();
    let dumps = Arc::new(AtomicUsize::new(0));
    let server_dumps = Arc::clone(&dumps);
    let server = tokio::spawn(async move {
        while let Ok(frame) = read_frame(&mut c2s_server, MAX_FRAME_SIZE_DEFAULT).await {
            let env = TestRequestFrame::from_msgpack(&frame).expect("request envelope");
            let req: DbRequest = wire_decode(&env.req).expect("decode request");
            let response = match req {
                DbRequest::CreateCursor { .. } => DbResponse::CursorPage {
                    cursor_id: CursorId(5),
                    page: Box::new(QueryResult::records_only(vec![full_row(7, 42)])),
                    has_more: false,
                },
                DbRequest::Execute { batch, .. } => {
                    let (slot, entry) = batch.queries.iter().next().expect("one op");
                    assert!(
                        matches!(entry.op, BatchOp::InternerDump(_)),
                        "cursor de-intern must issue an op-60 dump"
                    );
                    server_dumps.fetch_add(1, Ordering::SeqCst);
                    batch_response(*slot, vec![dump_record(0, &[(7, "qty")])])
                }
                other => panic!("unexpected request: {other:?}"),
            };
            write_reply(&mut s2c_server, env.request_id, &response).await;
        }
    });

    let mut stream = client.stream_cursor(
        DB,
        Query::from("items").unwrap_build(),
        2,
        vec![ScopeTable {
            repo: REPO.to_owned(),
            incarnation: INC.to_vec(),
        }],
    );
    let record = stream
        .next()
        .await
        .expect("one row")
        .expect("cursor page de-interns");
    assert_eq!(record.get_value_i64("qty"), Some(42));
    assert!(
        stream.next().await.is_none(),
        "stream ends after the last page"
    );
    assert_eq!(
        dumps.load(Ordering::SeqCst),
        1,
        "the page refreshes the dictionary once"
    );

    drop(stream);
    drop(client);
    drop(client_read);
    drop(server_write);
    server.await.expect("emulated server task panicked");
}

#[tokio::test]
async fn cursor_page_after_dictionary_growth_refreshes_once() {
    let (client, mut c2s_server, mut s2c_server, client_read, server_write) = client_with_pipes();
    client
        .interner_cache()
        .get_or_create(DB, REPO)
        .insert_entry("alpha", 1);
    let dumps = Arc::new(AtomicUsize::new(0));
    let server_dumps = Arc::clone(&dumps);
    let server = tokio::spawn(async move {
        while let Ok(frame) = read_frame(&mut c2s_server, MAX_FRAME_SIZE_DEFAULT).await {
            let env = TestRequestFrame::from_msgpack(&frame).expect("request envelope");
            let req: DbRequest = wire_decode(&env.req).expect("decode request");
            let response = match req {
                DbRequest::CreateCursor { .. } => DbResponse::CursorPage {
                    cursor_id: CursorId(5),
                    page: Box::new(QueryResult::records_only(vec![full_row(1, 10)])),
                    has_more: true,
                },
                DbRequest::FetchNext { .. } => DbResponse::CursorPage {
                    cursor_id: CursorId(5),
                    page: Box::new(QueryResult::records_only(vec![full_row(2, 20)])),
                    has_more: false,
                },
                DbRequest::Execute { batch, .. } => {
                    let (slot, entry) = batch.queries.iter().next().expect("one op");
                    assert!(
                        matches!(entry.op, BatchOp::InternerDump(_)),
                        "dictionary growth must refresh through op 60"
                    );
                    server_dumps.fetch_add(1, Ordering::SeqCst);
                    batch_response(*slot, vec![dump_record(2, &[(1, "alpha"), (2, "beta")])])
                }
                other => panic!("unexpected request: {other:?}"),
            };
            write_reply(&mut s2c_server, env.request_id, &response).await;
        }
    });

    let mut stream = client.stream_cursor(
        DB,
        Query::from("items").unwrap_build(),
        2,
        vec![ScopeTable {
            repo: REPO.to_owned(),
            incarnation: INC.to_vec(),
        }],
    );
    let first = stream
        .next()
        .await
        .expect("first row")
        .expect("first page de-interns from the warm dictionary");
    assert_eq!(first.get_value_i64("alpha"), Some(10));
    assert_eq!(
        dumps.load(Ordering::SeqCst),
        0,
        "a known first page must not refresh"
    );
    let second = stream
        .next()
        .await
        .expect("second row")
        .expect("second page refreshes once and de-interns");
    assert_eq!(second.get_value_i64("beta"), Some(20));
    assert!(stream.next().await.is_none(), "stream ends after page two");
    assert_eq!(
        dumps.load(Ordering::SeqCst),
        1,
        "the grown dictionary refreshes exactly once"
    );

    drop(stream);
    drop(client);
    drop(client_read);
    drop(server_write);
    server.await.expect("emulated server task panicked");
}
