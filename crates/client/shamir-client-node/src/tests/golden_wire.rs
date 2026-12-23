//! Golden bytes shared with `execute.test.js`: the quick-start batches the
//! TypeScript lowering writes decode here, and the replies the fake native
//! replays are exactly what this side encodes.

#[path = "../execute/batch_reply.rs"]
mod batch_reply;

use std::collections::BTreeMap;

use batch_reply::{encode_batch_reply, value_plans};
use shamir_client::builder::batch::Batch;
use shamir_client::builder::shamir_collections::TMap;
use shamir_client::builder::FilterValue;
use shamir_client::{BatchRequest, BatchResponse};
use shamir_query_types::admin::{DictionaryDumpReceipt, DictionaryReceipt, DictionaryTouchReceipt};
use shamir_query_types::batch::BatchOp;
use shamir_query_types::read::query_result::QueryResultValue;
use shamir_query_types::read::{
    FieldId, OpSlot, OutputSlot, QueryRecord, QueryResult, TypedReplyDto,
};
use shamir_query_types::subscription_wire::{SubscribeGrant, SubscriptionResultValue};
use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_types::wire::{DbRequest, DbResponse, WireFault, WireFaultCode};
use shamir_query_types::write::DVal;
use shamir_query_types::TableRef;

const REQUESTS: &str = include_str!("golden/requests.txt");
const REPLIES: &str = include_str!("golden/replies.txt");

const INC: [u8; 16] = [7; 16];
const ID1: &str = "8C2kCzsB2fJy9MiZos1mS";
const ID2: &str = "FP4VQzjM4KcwHiS8cj2Xs";

fn golden(file: &str, name: &str) -> Vec<u8> {
    let hex = file
        .lines()
        .filter_map(|line| line.split_once(' '))
        .find(|(entry, _)| *entry == name)
        .map(|(_, hex)| hex.trim())
        .unwrap_or_else(|| panic!("no golden entry {name}"));
    (0..hex.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(&hex[at..at + 2], 16).expect("hex"))
        .collect()
}

fn request(name: &str) -> BatchRequest {
    wire_decode(&golden(REQUESTS, name))
        .unwrap_or_else(|error| panic!("golden request {name} must decode: {error}"))
}

fn ops(batch: &BatchRequest) -> Vec<&BatchOp> {
    batch.queries.values().map(|entry| &entry.op).collect()
}

fn field(id: u64) -> FieldId {
    FieldId::new(id).expect("nonzero field id")
}

fn document(fields: Vec<(u64, DVal)>) -> DVal {
    let mut map = TMap::default();
    for (id, value) in fields {
        map.insert(field(id), value);
    }
    DVal::Map(map)
}

fn text(value: &str) -> DVal {
    DVal::String(value.to_owned())
}

#[test]
fn quick_start_requests_of_the_typescript_lowering_decode() {
    let mk = request("mk");
    assert!(
        matches!(ops(&mk)[..], [BatchOp::CreateDb(op)] if op.create_db == "shop"),
        "{mk:?}"
    );

    let tables = request("t");
    assert!(
        matches!(
            ops(&tables)[..],
            [BatchOp::CreateRepo(repo), BatchOp::CreateTable(table)]
                if repo.create_repo == "main" && table.create_table == "items"
        ),
        "{tables:?}"
    );

    let dump = request("dump");
    assert!(
        matches!(ops(&dump)[..], [BatchOp::InternerDump(op)] if op.interner_dump == "main"),
        "{dump:?}"
    );

    let touch = request("touch");
    assert!(
        matches!(
            ops(&touch)[..],
            [BatchOp::InternerTouch(op)] if op.names == ["id", "qty"] && op.incarnation == INC
        ),
        "{touch:?}"
    );

    let write = request("w");
    assert_eq!(write.scopes.len(), 1, "the repo scope travels with names");
    let [BatchOp::Set(set)] = ops(&write)[..] else {
        panic!("w must be one upsert: {write:?}")
    };
    assert_eq!(set.set, TableRef::new("items"));
    assert_eq!(set.key, document(vec![(1, text("a"))]));
    assert_eq!(set.value, document(vec![(1, text("a")), (2, DVal::Int(1))]));

    let read = request("r");
    assert!(
        matches!(
            ops(&read)[..],
            [BatchOp::Read(query)] if query.from == TableRef::new("items") && query.r#where.is_some()
        ),
        "{read:?}"
    );
}

fn response(results: Vec<QueryResult>) -> BatchResponse {
    let mut slots = TMap::default();
    for (slot, result) in results.into_iter().enumerate() {
        slots.insert(OpSlot(slot as u64), result);
    }
    BatchResponse {
        id: 0,
        results: slots,
        execution_plan: Vec::new(),
        edge_provenance: TMap::default(),
        execution_time_us: 0,
        transaction: None,
        interner_delta: TMap::default(),
    }
}

fn rows(records: Vec<QueryRecord>) -> QueryResult {
    QueryResult {
        records,
        ..Default::default()
    }
}

fn receipt(receipt: DictionaryReceipt) -> QueryResult {
    rows(vec![QueryRecord::TypedReply(Box::new(
        TypedReplyDto::DictionaryReceipt(receipt),
    ))])
}

fn dump_receipt(names: &[&str]) -> QueryResult {
    receipt(DictionaryReceipt::Dump(DictionaryDumpReceipt {
        incarnation: INC,
        watermark: names.len() as u64,
        entries: (1u64..)
            .zip(names)
            .map(|(id, name)| (id, (*name).to_owned()))
            .collect(),
    }))
}

fn assert_golden(name: &str, response: BatchResponse) {
    let bytes = encode_batch_reply(response, &[]).expect("encode the reply");
    assert_eq!(bytes, golden(REPLIES, name), "golden reply {name}");
}

#[test]
fn replayed_replies_are_what_this_side_encodes() {
    assert_golden("ack", response(Vec::new()));
    assert_golden("dump_empty", response(vec![dump_receipt(&[])]));
    assert_golden(
        "touch",
        response(vec![receipt(DictionaryReceipt::Touch(
            DictionaryTouchReceipt {
                incarnation: INC,
                observed_high: 2,
                ids: vec![1, 2],
            },
        ))]),
    );
    assert_golden(
        "quickstart_row",
        response(vec![rows(vec![QueryRecord::Full(
            document(vec![(1, text("a")), (2, DVal::Int(1))]),
            Some(ID1.parse().expect("record id")),
        )])]),
    );
    assert_golden(
        "dump_named",
        response(vec![dump_receipt(&[
            "id", "min", "max", "odd", "blob", "ratio", "wide",
        ])]),
    );

    let full = QueryRecord::Full(
        document(vec![
            (1, text("a")),
            (2, DVal::Int(i64::MIN)),
            (3, DVal::Uint(u64::MAX)),
            (4, DVal::Int(9_007_199_254_740_993)),
            (5, DVal::Binary(vec![1, 2, 3])),
            (6, DVal::Float(1.5)),
            (7, DVal::Int(4_294_967_296)),
        ]),
        Some(ID1.parse().expect("record id")),
    );
    let mut projected = TMap::default();
    projected.insert(OutputSlot(0), text("a"));
    projected.insert(OutputSlot(1), DVal::Uint(u64::MAX));
    let projection = QueryRecord::Projection(projected, Some(ID2.parse().expect("record id")));
    let grant = QueryResult {
        value: Some(QueryResultValue::Grant(SubscriptionResultValue::Subscribe(
            SubscribeGrant::granted(1, 7),
        ))),
        ..Default::default()
    };
    let mut read = response(vec![rows(vec![full]), rows(vec![projection]), grant]);
    read.execution_plan = vec![vec![OpSlot(0), OpSlot(1), OpSlot(2)]];
    read.execution_time_us = 5;
    assert_golden("read", read);

    let fault = DbResponse::Error {
        fault: Box::new(WireFault {
            row_index: Some(2),
            ..WireFault::code(WireFaultCode::Validation)
        }),
    };
    assert_eq!(
        wire_encode(&fault).expect("encode the fault"),
        golden(REPLIES, "fault"),
        "golden reply fault"
    );
}

/// A client hands the values of `call`, sub-batch and `for_each` results over
/// raw; without resolving them the success reply cannot be encoded.
#[test]
fn raw_result_values_are_resolved_by_the_request_and_encoded() {
    let inner = || {
        let mut batch = Batch::new();
        batch.call("c", "f", Vec::<FilterValue>::new());
        batch.build()
    };
    let mut batch = Batch::new();
    batch.call("call", "f", Vec::<FilterValue>::new());
    batch.sub_batch_no_bind("sub", inner());
    batch.for_each("each", FilterValue::Array(Vec::new()), 0, inner());
    let request = batch.build();

    let called = || QueryResult::with_value(QueryResultValue::Call(DVal::Int(5)));
    let child = || BTreeMap::from([(OpSlot(0), called())]);
    let expected = encode_batch_reply(
        response(vec![
            called(),
            QueryResult::with_value(QueryResultValue::SubBatch(child())),
            QueryResult::with_value(QueryResultValue::Loop(vec![child(), child()])),
        ]),
        &[],
    )
    .expect("encode the resolved reply");

    let decode_raw = || match wire_decode::<DbResponse>(&expected).expect("decode the reply") {
        DbResponse::Batch { response } => response,
        other => panic!("expected a batch reply, got {other:?}"),
    };
    encode_batch_reply(decode_raw(), &[]).expect_err("raw values cannot be encoded");
    let bytes =
        encode_batch_reply(decode_raw(), &value_plans(&request)).expect("resolved by the request");
    assert_eq!(bytes, expected);
}

/// The addon's `request` method takes these with its strict numeric reader.
#[test]
fn whole_requests_of_the_lowering_decode_as_db_requests() {
    let decode = |name: &str| {
        wire_decode::<DbRequest>(&golden(REQUESTS, name))
            .unwrap_or_else(|error| panic!("golden request {name} must decode: {error}"))
    };
    assert!(matches!(
        decode("tx_begin"),
        DbRequest::TxBegin { db, repo, .. } if db == "shop" && repo == "main"
    ));
    assert!(matches!(
        decode("tx_execute"),
        DbRequest::TxExecute { tx_handle: 5, .. }
    ));
    assert!(matches!(
        decode("create_cursor"),
        DbRequest::CreateCursor { page_size: 1, scopes, .. } if scopes[0].incarnation == INC
    ));
    assert!(matches!(
        decode("get_record"),
        DbRequest::GetRecord { key, scopes, .. } if key.0 == [9; 16] && scopes[0].repo == "main"
    ));
}
