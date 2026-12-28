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
    BatchResponse::default()
        .with_id(0)
        .with_results(slots)
        .with_execution_plan(Vec::new())
        .with_edge_provenance(TMap::default())
        .with_execution_time_us(0)
        .with_transaction(None)
        .with_interner_delta(TMap::default())
}

fn rows(records: Vec<QueryRecord>) -> QueryResult {
    QueryResult::default().with_records(records)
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

/// A newer server buffer may add members to a typed-reply payload; the Node
/// side's inbound codec must decode the known members and the native reply
/// encoder must re-emit the known record intact.
#[test]
fn newer_buffer_receipt_survives_native_reply_encoding() {
    // Typed reply id 20 (`BufferConfig`): `{0: config, 1: op_kind, 2: table,
    // 3: repo}` with `{0: max_bytes, 1: max_entries}` config (no ttl).
    let canonical: [u8; 19] = [
        0x81, 0x14, 0x84, 0x00, 0x82, 0x00, 0xcd, 0x04, 0x00, 0x01, 0x02, 0x01, 0x01, 0x02, 0xa1,
        0x74, 0x03, 0xa1, 0x72,
    ];
    let QueryRecord::TypedReply(reply) = wire_decode::<QueryRecord>(&canonical)
        .unwrap_or_else(|error| panic!("fixture record must decode: {error}"))
    else {
        panic!("fixture must be a typed reply record")
    };
    assert!(
        matches!(&*reply, TypedReplyDto::BufferConfig(_)),
        "{reply:?}"
    );
    let record = QueryRecord::TypedReply(reply);

    let baseline = wire_encode(&DbResponse::Batch {
        response: response(vec![rows(vec![record])]),
    })
    .expect("encode the baseline frame");
    let at = baseline
        .windows(canonical.len())
        .position(|window| window == canonical)
        .expect("canonical record embedded in the baseline frame");

    // Same record plus a newer member `{9: {"x": [null]}}` before the known
    // members (payload header 84 -> 85).
    let mut newer = canonical.to_vec();
    newer[2] = 0x85;
    newer.splice(3..3, [0x09, 0x81, 0xa1, 0x78, 0x91, 0xc0]);
    let mut frame = baseline.clone();
    frame.splice(at..at + canonical.len(), newer);

    let DbResponse::Batch { response } =
        wire_decode::<DbResponse>(&frame).expect("the newer frame must decode")
    else {
        panic!("expected a batch reply")
    };
    let encoded = encode_batch_reply(response, &[]).expect("re-encode the decoded reply");
    assert_eq!(
        encoded, baseline,
        "the unknown newer member is dropped and the known record survives"
    );
}

/// A newer server buffer may also add members to the list-directory receipt
/// (reply id 26); the shared reader must skip the unknown member's nested
/// value, keep the known members, and refuse a repeated member id.
#[test]
fn newer_list_directory_receipt_skips_unknown_and_refuses_duplicates() {
    // Typed reply id 26 (`ListDirectory`): `{0: 4 (Users), 1: [entry]}` with
    // one `{0: name, 1: principal64, 2: superuser}` entry (member 3 omitted
    // when the database is `None`).
    let canonical: [u8; 17] = [
        0x81, 0x1a, 0x82, 0x00, 0x04, 0x01, 0x91, 0x83, 0x00, 0xa1, 0x75, 0x01, 0xcd, 0x04, 0x00,
        0x02, 0xc3,
    ];
    let QueryRecord::TypedReply(reply) = wire_decode::<QueryRecord>(&canonical)
        .unwrap_or_else(|error| panic!("fixture record must decode: {error}"))
    else {
        panic!("fixture must be a typed reply record")
    };
    assert!(
        matches!(&*reply, TypedReplyDto::ListDirectory(_)),
        "{reply:?}"
    );
    let record = QueryRecord::TypedReply(reply);

    let baseline = wire_encode(&DbResponse::Batch {
        response: response(vec![rows(vec![record])]),
    })
    .expect("encode the baseline frame");
    let at = baseline
        .windows(canonical.len())
        .position(|window| window == canonical)
        .expect("canonical record embedded in the baseline frame");

    // Same record plus a newer member `{9: {"x": [null]}}` before the known
    // members (payload header 82 -> 83): the unknown member's nested map and
    // array must be drained, the known members decoded, and the re-encoded
    // reply byte-identical to the baseline.
    let mut newer = canonical.to_vec();
    newer[2] = 0x83;
    newer.splice(3..3, [0x09, 0x81, 0xa1, 0x78, 0x91, 0xc0]);
    let mut frame = baseline.clone();
    frame.splice(at..at + canonical.len(), newer);

    let DbResponse::Batch { response } =
        wire_decode::<DbResponse>(&frame).expect("the newer frame must decode")
    else {
        panic!("expected a batch reply")
    };
    let encoded = encode_batch_reply(response, &[]).expect("re-encode the decoded reply");
    assert_eq!(
        encoded, baseline,
        "the unknown newer member is dropped and the known record survives"
    );

    // The same record with the unknown id 9 repeated (`{9: {"x": [null]},
    // 9: 1}`, payload header 82 -> 84): the duplicate member id is refused
    // even though neither occurrence is a known id.
    let mut duplicated = canonical.to_vec();
    duplicated[2] = 0x84;
    duplicated.splice(3..3, [0x09, 0x81, 0xa1, 0x78, 0x91, 0xc0, 0x09, 0x01]);
    let mut frame = baseline;
    frame.splice(at..at + canonical.len(), duplicated);
    assert!(
        wire_decode::<DbResponse>(&frame).is_err(),
        "a duplicated unknown member id must be refused"
    );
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
    let grant = QueryResult::default().set_value(Some(QueryResultValue::Grant(
        SubscriptionResultValue::Subscribe(SubscribeGrant::granted(1, 7)),
    )));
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

#[test]
fn skipped_visibility_dependency_marker_survives_planned_read_roundtrip() {
    let request = request("r");
    let marker = QueryResult::with_value(QueryResultValue::Call(DVal::Array(vec![
        DVal::String("visibility_dependency_pending".to_owned()),
        DVal::Binary(vec![0x5a; 16]),
    ])))
    .with_skipped(true);
    let expected = wire_encode(&DbResponse::Batch {
        response: response(vec![marker]),
    })
    .expect("encode the marker reply");
    let DbResponse::Batch { response: decoded } =
        wire_decode::<DbResponse>(&expected).expect("decode the marker reply")
    else {
        panic!("expected a batch reply")
    };
    let encoded = encode_batch_reply(decoded, &value_plans(&request))
        .expect("the exact skipped marker is not resolved as a read value");
    assert_eq!(encoded, expected);
}

#[test]
fn skipped_nonmarker_raw_value_still_refuses_planned_read_resolution() {
    let request = request("r");
    let nonmarker = QueryResult::with_value(QueryResultValue::Call(DVal::Array(vec![
        DVal::String("visibility_dependency_pending".to_owned()),
        DVal::Binary(vec![0x5a; 15]),
    ])))
    .with_skipped(true);
    let encoded = wire_encode(&DbResponse::Batch {
        response: response(vec![nonmarker]),
    })
    .expect("encode the nonmarker reply");
    let DbResponse::Batch { response: decoded } =
        wire_decode::<DbResponse>(&encoded).expect("decode the nonmarker reply")
    else {
        panic!("expected a batch reply")
    };
    assert!(
        encode_batch_reply(decoded, &value_plans(&request)).is_err(),
        "a similarly shaped but invalid marker must not bypass planned resolution"
    );
}

/// The client leaves `call`, sub-batch and `for_each` result values raw, and
/// a raw value cannot be encoded again: the request says what each one holds.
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
