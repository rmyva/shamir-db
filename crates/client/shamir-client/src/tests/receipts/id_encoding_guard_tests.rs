//! Behavioral tests for ref-bearing batches after the result-encoding knob
//! removal (§14): the wire is pinned to Id encoding and the old
//! `IdEncodingWithRefs` guard (which refused a caller-supplied
//! `result_encoding = Id` on a ref-bearing batch before the send) no longer
//! exists — there is no encoding a caller could supply. A ref-bearing batch
//! is therefore SENT UNCHANGED, and these tests (rewritten, not deleted,
//! from the former guard tests) assert exactly that against an emulated
//! server over the REAL `Client` duplex pipes.
//!
//! REVERT ORACLE: a regression that drops a ref-bearing read from the
//! outgoing batch, or mangles its `$query` ref, fails the on-server op/ref
//! assertions below.

use shamir_collections::{new_map, TMap};
use shamir_connect::common::envelope::ResponseEnvelope;
use shamir_query_types::batch::{BatchOp, BatchRequest, BatchResponse, QueryEntry};
use shamir_query_types::filter::{Filter, FilterValue};
use shamir_query_types::read::{
    FieldId, FieldTarget, IdPath, OpSlot, QueryResult, ReadQuery, RefStep, Select, Temporal,
};
use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_types::wire::{DbRequest, DbResponse};
use shamir_transport_tcp::framing::{read_frame, write_frame, MAX_FRAME_SIZE_DEFAULT};
use std::time::Duration;
use tokio::io::{duplex, split};

/// No-hang revert oracle: the client-side `execute_with_touch` calls in the
/// negative tests are wrapped in this budget so a revert that makes the
/// client await a reply forever fails with a timeout instead of hanging CI.
const SEND_BUDGET: Duration = Duration::from_secs(30);

use crate::client::LifecycleHooks;
use crate::client::TestRequestFrame;
use crate::Client;

fn read_op(field: u64, value: FilterValue) -> BatchOp {
    BatchOp::Read(ReadQuery {
        from: shamir_query_types::TableRef::new("t"),
        select: Select::all(),
        r#where: Some(Filter::Eq {
            field: FieldTarget::Source(IdPath::new(vec![FieldId::new(field).unwrap()]).unwrap()),
            value,
        }),
        group_by: None,
        order_by: None,
        pagination: Default::default(),
        count_total: false,
        temporal: Temporal::Latest,
        with_version: false,
        explain: false,
    })
}

/// Read-only batch with a single aliased query.
fn read_batch(where_value: FilterValue) -> BatchRequest {
    let mut queries: TMap<OpSlot, QueryEntry> = TMap::default();
    queries.insert(
        OpSlot(0),
        QueryEntry {
            op: read_op(1, where_value),
            return_result: true,
            after: Vec::new(),
            when: None,
            abort_on_skip: false,
        },
    );
    BatchRequest::default()
        .with_id(0)
        .with_name(None)
        .with_transactional(false)
        .with_isolation(None)
        .with_visibility_wait(None)
        .with_durability(None)
        .with_index_visibility(None)
        .with_queries(queries)
        .with_return_all(true)
        .with_return_only(None)
        .with_limits(Default::default())
        .with_interner_epochs(TMap::default())
        .with_scopes(Vec::new())
}

/// Build a `Client` over duplex halves; returns the client plus the
/// test-held server-side halves.
fn client_over_duplex() -> (
    Client,
    tokio::io::DuplexStream,
    tokio::io::DuplexStream,
    tokio::io::ReadHalf<tokio::io::DuplexStream>,
) {
    let (c2s_client_side, c2s_server_side) = duplex(64 * 1024);
    let (s2c_client_side, s2c_server_side) = duplex(64 * 1024);
    let (client_reader, _unused_s2c_write) = split(s2c_client_side);
    let (_unused_c2s_read, client_writer) = split(c2s_client_side);
    let client = Client::for_test(client_reader, client_writer, LifecycleHooks::default());
    (client, c2s_server_side, s2c_server_side, _unused_c2s_read)
}

/// Craft a minimal valid empty `BatchResponse` the client parser accepts.
fn empty_batch_response(slot: OpSlot) -> BatchResponse {
    let mut results = new_map();
    results.insert(slot, QueryResult::default());
    BatchResponse::default()
        .with_id(0)
        .with_results(results)
        .with_execution_plan(Vec::new())
        .with_edge_provenance(new_map())
        .with_execution_time_us(0)
        .with_transaction(None)
        .with_interner_delta(new_map())
}

/// A ref-bearing READ-only batch is SENT unchanged (the removed guard used
/// to refuse an explicit Id encoding pre-send; with the encoding knob gone
/// there is nothing to refuse). The emulated server decodes the Execute
/// request, asserts the ref-bearing read is present, and answers a minimal
/// valid `BatchResponse`; the client call succeeds.
#[tokio::test]
async fn rv_client_5212ed16_refbearing_read_batch_is_sent_unchanged() {
    let (client, mut c2s, mut s2c, _unused_c2s_read) = client_over_duplex();
    client.set_server_query_version_for_test(2);

    let server = tokio::spawn(async move {
        let frame = read_frame(&mut c2s, MAX_FRAME_SIZE_DEFAULT)
            .await
            .expect("execute frame");
        let env = TestRequestFrame::from_msgpack(&frame).expect("request envelope");
        let req: DbRequest = wire_decode(&env.req).expect("decode DbRequest");
        let DbRequest::Execute { batch, .. } = &req else {
            panic!("emulated server: unexpected request {req:?}");
        };
        assert!(
            batch.queries.contains_key(&OpSlot(0)),
            "ref-bearing read op must be sent"
        );
        let response = empty_batch_response(OpSlot(0));
        let payload = wire_encode(&DbResponse::Batch { response }).expect("encode response");
        let bytes = ResponseEnvelope::ok(env.request_id, payload)
            .to_msgpack()
            .expect("encode envelope");
        write_frame(&mut s2c, &bytes).await.expect("write reply");
    });

    let batch = read_batch(FilterValue::QueryRef {
        reference: RefStep {
            op: OpSlot(0),
            steps: Vec::new(),
        },
    });
    tokio::time::timeout(SEND_BUDGET, client.execute_with_touch("db", batch))
        .await
        .expect("execute_with_touch must not hang")
        .expect("ref-bearing batch must be sent and succeed");

    drop(client);
    drop(_unused_c2s_read);
    server.await.expect("emulated server task panicked");
}

/// A ref-free read batch flows unchanged: the emulated server decodes the
/// Execute request; the client call succeeds on the empty BatchResponse
/// reply.
///
/// REVERT ORACLE: unaffected by the guard revert (must keep passing).
#[tokio::test]
async fn rv_client_5212ed16_id_encoding_without_refs_is_sent_unchanged() {
    let (client, mut c2s, mut s2c, _unused_c2s_read) = client_over_duplex();
    client.set_server_query_version_for_test(2);

    let server = tokio::spawn(async move {
        let frame = read_frame(&mut c2s, MAX_FRAME_SIZE_DEFAULT)
            .await
            .expect("execute frame");
        let env = TestRequestFrame::from_msgpack(&frame).expect("request envelope");
        let req: DbRequest = wire_decode(&env.req).expect("decode DbRequest");
        let DbRequest::Execute { .. } = &req else {
            panic!("emulated server: unexpected request {req:?}");
        };
        let response = empty_batch_response(OpSlot(0));
        let payload = wire_encode(&DbResponse::Batch { response }).expect("encode response");
        let bytes = ResponseEnvelope::ok(env.request_id, payload)
            .to_msgpack()
            .expect("encode envelope");
        write_frame(&mut s2c, &bytes).await.expect("write reply");
    });

    let batch = read_batch(FilterValue::String("alice".into()));
    client
        .execute_with_touch("db", batch)
        .await
        .expect("Id-encoded ref-free batch must be sent and succeed");

    drop(client);
    drop(_unused_c2s_read);
    server.await.expect("emulated server task panicked");
}

/// A ref-bearing batch keeps its `$query` ref intact on the wire: the
/// emulated server asserts the read's filter still decodes to a `QueryRef`
/// (the old `Name`-encoding-preservation test, rewritten for the pinned Id
/// encoding); the client call succeeds.
#[tokio::test]
async fn rv_client_5212ed16_refbearing_filter_travels_intact() {
    let (client, mut c2s, mut s2c, _unused_c2s_read) = client_over_duplex();
    client.set_server_query_version_for_test(2);

    let server = tokio::spawn(async move {
        let frame = read_frame(&mut c2s, MAX_FRAME_SIZE_DEFAULT)
            .await
            .expect("execute frame");
        let env = TestRequestFrame::from_msgpack(&frame).expect("request envelope");
        let req: DbRequest = wire_decode(&env.req).expect("decode DbRequest");
        let DbRequest::Execute { batch, .. } = &req else {
            panic!("emulated server: unexpected request {req:?}");
        };
        let entry = batch.queries.get(&OpSlot(0)).expect("read op present");
        let BatchOp::Read(query) = &entry.op else {
            panic!("expected a Read op, got {:?}", entry.op)
        };
        assert!(
            matches!(
                &query.r#where,
                Some(Filter::Eq {
                    value: FilterValue::QueryRef { .. },
                    ..
                })
            ),
            "the $query ref must travel intact, got {:?}",
            query.r#where
        );
        let response = empty_batch_response(OpSlot(0));
        let payload = wire_encode(&DbResponse::Batch { response }).expect("encode response");
        let bytes = ResponseEnvelope::ok(env.request_id, payload)
            .to_msgpack()
            .expect("encode envelope");
        write_frame(&mut s2c, &bytes).await.expect("write reply");
    });

    let batch = read_batch(FilterValue::QueryRef {
        reference: RefStep {
            op: OpSlot(0),
            steps: Vec::new(),
        },
    });
    tokio::time::timeout(SEND_BUDGET, client.execute_with_touch("db", batch))
        .await
        .expect("execute_with_touch must not hang")
        .expect("ref-bearing batch must be sent and succeed");

    drop(client);
    drop(_unused_c2s_read);
    server.await.expect("emulated server task panicked");
}

/// A ref-bearing WRITE batch (read-with-ref at slot 0 + insert at slot 1)
/// is SENT unchanged (the removed guard used to refuse an explicit Id
/// encoding before the touch loop ran; with the encoding knob gone there is
/// nothing to refuse). The emulated server decodes the Execute request,
/// asserts both ops are present, and answers a minimal valid
/// `BatchResponse`; the client call succeeds.
#[tokio::test]
async fn rv_client_5212ed16_refbearing_write_batch_is_sent_unchanged() {
    let (client, mut c2s, mut s2c, _unused_c2s_read) = client_over_duplex();
    client.set_server_query_version_for_test(2);

    let server = tokio::spawn(async move {
        let frame = read_frame(&mut c2s, MAX_FRAME_SIZE_DEFAULT)
            .await
            .expect("execute frame");
        let env = TestRequestFrame::from_msgpack(&frame).expect("request envelope");
        let req: DbRequest = wire_decode(&env.req).expect("decode DbRequest");
        let DbRequest::Execute { batch, .. } = &req else {
            panic!("emulated server: unexpected request {req:?}");
        };
        assert!(
            batch.queries.contains_key(&OpSlot(0)) && batch.queries.contains_key(&OpSlot(1)),
            "both the ref-bearing read and the insert must be sent"
        );
        let mut results = new_map();
        results.insert(OpSlot(0), QueryResult::default());
        results.insert(OpSlot(1), QueryResult::default());
        let response = BatchResponse::default()
            .with_id(0)
            .with_results(results)
            .with_execution_plan(Vec::new())
            .with_edge_provenance(new_map())
            .with_execution_time_us(0)
            .with_transaction(None)
            .with_interner_delta(new_map());
        let payload = wire_encode(&DbResponse::Batch { response }).expect("encode response");
        let bytes = ResponseEnvelope::ok(env.request_id, payload)
            .to_msgpack()
            .expect("encode envelope");
        write_frame(&mut s2c, &bytes).await.expect("write reply");
    });

    let mut queries: TMap<OpSlot, QueryEntry> = TMap::default();
    queries.insert(
        OpSlot(0),
        QueryEntry {
            op: read_op(
                1,
                FilterValue::QueryRef {
                    reference: RefStep {
                        op: OpSlot(1),
                        steps: Vec::new(),
                    },
                },
            ),
            return_result: true,
            after: Vec::new(),
            when: None,
            abort_on_skip: false,
        },
    );
    queries.insert(
        OpSlot(1),
        QueryEntry {
            op: BatchOp::Insert(shamir_query_types::write::InsertOp {
                insert_into: shamir_query_types::TableRef::new("t"),
                records_idmsgpack: Vec::new(),
                select: None,
                on_conflict: None,
            }),
            return_result: true,
            after: Vec::new(),
            when: None,
            abort_on_skip: false,
        },
    );
    let batch = BatchRequest::default()
        .with_id(0)
        .with_name(None)
        .with_transactional(false)
        .with_isolation(None)
        .with_visibility_wait(None)
        .with_durability(None)
        .with_index_visibility(None)
        .with_queries(queries)
        .with_return_all(true)
        .with_return_only(None)
        .with_limits(Default::default())
        .with_interner_epochs(TMap::default())
        .with_scopes(Vec::new());

    tokio::time::timeout(SEND_BUDGET, client.execute_with_touch("db", batch))
        .await
        .expect("execute_with_touch must not hang")
        .expect("ref-bearing write batch must be sent and succeed");

    drop(client);
    drop(_unused_c2s_read);
    server.await.expect("emulated server task panicked");
}
