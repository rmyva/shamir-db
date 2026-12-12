//! WIRE-DICT-2 item 2 regression tests (client v2 id-keyed INSERT path).
//!
//! §3 of `wire-dict-2-operands-preflight.md`: the drain in
//! `interner_cache/ops.rs` (`execute_with_touch`) must keep every executable
//! marker row — `$param`, `$query` (including optional `path`), `$fn`,
//! `$cond`, `$expr`, plus contextual `$ref` inside a `$fn` argument — on
//! `InsertOp.values` at ANY nested depth (map / list / set), and divert only
//! fully-literal rows into `records_idmsgpack`.
//! The client-recognized marker families and literal `$ref` have distinct flows.
//!
//! REAL outgoing-request capture seam: `Client::for_test` duplex pipes plus
//! an emulated server that decodes the client's single `DbRequest::Execute`
//! frame, hands the decoded `BatchRequest` back through a oneshot channel,
//! and answers with a minimal valid `BatchResponse` so
//! `execute_with_touch` completes. No real server is started.

use tokio::io::{duplex, split, DuplexStream, ReadHalf, WriteHalf};
use tokio::sync::oneshot;

use shamir_collections::new_map;
use shamir_connect::common::envelope::{RequestEnvelope, ResponseEnvelope};
use shamir_query_builder::batch::Batch;
use shamir_query_builder::write::Insert;
use shamir_query_types::batch::{BatchOp, BatchRequest, BatchResponse, ResultEncoding};
use shamir_query_types::read::{QueryRecord, QueryResult};
use shamir_query_types::wire::{DbRequest, DbResponse};
use shamir_query_types::write::InsertOp;
use shamir_transport_tcp::framing::{read_frame, write_frame, MAX_FRAME_SIZE_DEFAULT};
use shamir_types::mpack;
use shamir_types::record_view::RecordView;
use shamir_types::types::common::TSet;
use shamir_types::types::value::{QueryValue, Value};

use crate::client::LifecycleHooks;
use crate::Client;

const DB: &str = "wd2";
const REPO: &str = "main";
const ALIAS: &str = "w";

/// Duplex client + emulated single-request server that captures the decoded
/// outgoing `BatchRequest` — the request-capture helpers keep the unused
/// split halves alive until they have captured the request and joined the
/// emulated server task.
struct Harness {
    client: Client,
    op_rx: oneshot::Receiver<BatchRequest>,
    server: tokio::task::JoinHandle<()>,
    client_read: ReadHalf<DuplexStream>,
    server_write: WriteHalf<DuplexStream>,
}

/// Build the client + emulated server pair. `warm` pre-populates the
/// per-repo `FieldMap` so `execute_with_touch` never needs an extra
/// interner-touch roundtrip; every field name used in the batch (including
/// marker key names, which the drain must resolve while classifying) is
/// listed with a distinguishable id.
async fn harness(warm: &[(&str, u64)]) -> Harness {
    let (c2s_client, mut c2s_server) = duplex(64 * 1024);
    let (mut s2c_server, c2s_client_reader) = duplex(64 * 1024);
    let (client_reader, server_write) = split(c2s_client_reader);
    let (client_read, client_writer) = split(c2s_client);
    let client = Client::for_test(client_reader, client_writer, LifecycleHooks::default());
    client.set_server_query_version_for_test(2);
    let fm = client.interner_cache().get_or_create(DB, REPO);
    for (name, id) in warm {
        fm.insert_entry(name, *id);
    }
    let (op_tx, op_rx) = oneshot::channel::<BatchRequest>();
    let server = tokio::spawn(async move {
        let frame = read_frame(&mut c2s_server, MAX_FRAME_SIZE_DEFAULT)
            .await
            .expect("client request frame");
        let env = RequestEnvelope::from_msgpack(&frame).expect("request envelope");
        let req: DbRequest = rmp_serde::from_slice(&env.req).expect("decode DbRequest");
        let DbRequest::Execute { batch, .. } = req else {
            panic!("expected Execute")
        };
        let mut results = new_map();
        for alias in batch.queries.keys() {
            let mut result = QueryResult::default();
            result
                .records
                .push(QueryRecord::Direct(Value::Map(new_map())));
            results.insert(alias.clone(), result);
        }
        op_tx
            .send(batch)
            .expect("request capture channel still open");
        let response = BatchResponse {
            id: Value::Null,
            results,
            execution_plan: Vec::new(),
            edge_provenance: new_map(),
            execution_time_us: 0,
            transaction: None,
            interner_delta: new_map(),
        };
        let payload = rmp_serde::to_vec_named(&DbResponse::Batch { response }).unwrap();
        let bytes = ResponseEnvelope::ok(env.request_id, payload)
            .to_msgpack()
            .unwrap();
        write_frame(&mut s2c_server, &bytes).await.unwrap();
    });
    Harness {
        client,
        op_rx,
        server,
        client_read,
        server_write,
    }
}

/// Run `execute_with_touch` against the harness and return the captured
/// outgoing `InsertOp` for alias [`ALIAS`].
async fn execute_and_capture(harness: Harness, row: QueryValue) -> InsertOp {
    let Harness {
        client,
        op_rx,
        server,
        client_read,
        server_write,
    } = harness;
    let mut batch = Batch::new();
    batch.insert(ALIAS, Insert::with_repo(REPO, "items").row(row));
    let _response = client
        .execute_with_touch(DB, batch.build())
        .await
        .expect("execute_with_touch completes");
    let batch = op_rx.await.expect("captured request");
    // A split duplex only reaches EOF once BOTH halves are gone; drop the
    // unused halves so the emulated server task can be joined below.
    drop(client);
    drop(client_read);
    drop(server_write);
    server.await.expect("emulated server task panicked");
    let entry = batch.queries.get(ALIAS).expect("alias captured");
    match &entry.op {
        BatchOp::Insert(op) => op.clone(),
        other => panic!("expected Insert op, got {other:?}"),
    }
}

/// Like [`execute_and_capture`], but the batch also carries a PRECEDING read
/// query under alias `previous`, so a `$query` marker in the row can refer to
/// a genuinely earlier alias (query-ref semantics) instead of the insert's
/// own alias. Capture still targets alias [`ALIAS`].
async fn execute_and_capture_with_read(harness: Harness, row: QueryValue) -> InsertOp {
    let Harness {
        client,
        op_rx,
        server,
        client_read,
        server_write,
    } = harness;
    let mut batch = Batch::new();
    batch.query(
        "previous",
        shamir_query_builder::Query::with_repo(REPO, "items"),
    );
    // Probe read whose filter carries a `$query` query-ref to `previous`, so
    // `execute_with_touch`'s batch ref guard classifies a `$query` ref on the
    // read-filter path. Query fields are not write-touched, so they are not
    // listed in the warm FieldMap below.
    batch.query(
        "probe",
        shamir_query_builder::Query::from("items").where_eq(
            "sku",
            shamir_query_builder::val::qref("@previous", "[0].sku"),
        ),
    );
    batch.insert(ALIAS, Insert::with_repo(REPO, "items").row(row));
    let _response = client
        .execute_with_touch(DB, batch.build())
        .await
        .expect("execute_with_touch completes");
    let batch = op_rx.await.expect("captured request");
    // A split duplex only reaches EOF once BOTH halves are gone; drop the
    // unused halves so the emulated server task can be joined below.
    drop(client);
    drop(client_read);
    drop(server_write);
    server.await.expect("emulated server task panicked");
    assert_eq!(
        batch.result_encoding,
        ResultEncoding::Name,
        "refs in the preceding read filter must keep the outgoing v2 request Name-encoded"
    );
    assert!(
        batch.queries.contains_key("previous"),
        "preceding read alias must be present in the outgoing batch"
    );
    let entry = batch.queries.get(ALIAS).expect("alias captured");
    match &entry.op {
        BatchOp::Insert(op) => op.clone(),
        other => panic!("expected Insert op, got {other:?}"),
    }
}

/// A `$param` marker map whose ONLY key is `$param`, nested inside a list
/// value, must keep the whole record on `values` (server-side substitution
/// required) instead of being drained into id-keyed storage bytes.
#[tokio::test]
async fn rv_client_7d21a03e_param_marker_nested_map_only_key_stays_in_values() {
    // $param's resolver payload is a bare string name
    // (param_subst.rs: `map.get("$param")` must yield `Value::Str`).
    let row = mpack!({ "sku": 1, "dyn": [ { "$param": "units" } ] });
    let harness = harness(&[("sku", 1), ("dyn", 2), ("$param", 3)]).await;
    let op = execute_and_capture(harness, row.clone()).await;
    assert_eq!(op.values, vec![row], "$param row must remain on values");
    assert!(
        op.records_idmsgpack.is_empty(),
        "$param row must not be diverted into records_idmsgpack"
    );
}

/// A `$query` marker carrying the optional `path` field must keep the record
/// on `values`; the id-keyed path cannot evaluate cross-query references.
/// The marker refers to a genuinely EARLIER alias (`previous`, a read query
/// added to the same batch ahead of the insert) rather than to the insert's
/// own alias `w`, so the query-ref is semantically valid. Capture still
/// targets alias `w`.
#[tokio::test]
async fn rv_client_1c94bb52_query_marker_with_path_stays_in_values() {
    // $query's wire shape is `{"$query": "<alias>", "path"?: "<path>"}` —
    // the alias payload is a bare string, with `path` as a sibling key
    // (FilterValue::QueryRef's named serde shape). Batch refs are classified
    // on the read-filter path, so this never creates a client-side issue —
    // but the fixture still prefers a valid earlier alias.
    let row = mpack!({ "sku": 1, "pick": { "$query": "@previous", "path": "[0].sku" } });
    let harness = harness(&[("sku", 1), ("pick", 2), ("$query", 3), ("path", 4)]).await;
    let op = execute_and_capture_with_read(harness, row.clone()).await;
    assert_eq!(op.values, vec![row], "$query row must remain on values");
    assert!(
        op.records_idmsgpack.is_empty(),
        "$query row must not be diverted into records_idmsgpack"
    );
}

/// `$fn` nested at depth through map → list → map keeps the record on
/// `values` (this is the one marker the current recursive predicate already
/// recognizes — regression guard against flattening it).
#[tokio::test]
async fn rv_client_58e0dd17_fn_marker_deep_nesting_stays_in_values() {
    let row = mpack!({ "sku": 1, "calc": [ { "nest": { "$fn": { "name": "upper", "args": [ "sku" ] } } } ] });
    let harness = harness(&[
        ("sku", 1),
        ("calc", 2),
        ("nest", 3),
        ("$fn", 4),
        ("name", 5),
        ("args", 6),
    ])
    .await;
    let op = execute_and_capture(harness, row.clone()).await;
    assert_eq!(op.values, vec![row], "$fn row must remain on values");
    assert!(
        op.records_idmsgpack.is_empty(),
        "$fn row must not be diverted into records_idmsgpack"
    );
}

/// A `$cond` marker nested in a list-of-maps value keeps the record on
/// `values` (conditional evaluation happens server-side).
#[tokio::test]
async fn rv_client_29a4c8b6_cond_marker_in_list_stays_in_values() {
    // $cond's payload is a `Cond` struct: `if` is a `Filter` (tagged `op`),
    // `then`/`else` are FilterValues.
    let row = mpack!({ "sku": 1, "flags": [ { "$cond": { "if": { "op": "eq", "field": "sku", "value": 1 }, "then": 1, "else": 0 } } ] });
    let harness = harness(&[
        ("sku", 1),
        ("flags", 2),
        ("$cond", 3),
        ("if", 4),
        ("then", 5),
        ("else", 6),
        ("op", 7),
        ("field", 8),
        ("value", 9),
    ])
    .await;
    let op = execute_and_capture(harness, row.clone()).await;
    assert_eq!(op.values, vec![row], "$cond row must remain on values");
    assert!(
        op.records_idmsgpack.is_empty(),
        "$cond row must not be diverted into records_idmsgpack"
    );
}

/// An `$expr` marker nested inside a `QueryValue` set keeps the record on
/// `values` (expression evaluation happens server-side).
#[tokio::test]
async fn rv_client_6f13e5aa_expr_marker_in_set_stays_in_values() {
    // $expr's payload is a `FilterExpr` struct: `{ "op": "<lowercase>",
    // "args": [...] }` — not a free-form source string.
    let mut spec = TSet::<QueryValue>::default();
    spec.insert(mpack!({ "$expr": { "op": "add", "args": [ 1, 1 ] } }));
    let row = mpack!({ "sku": 1, "spec": @(Value::Set(spec)) });
    let harness = harness(&[
        ("sku", 1),
        ("spec", 2),
        ("$expr", 3),
        ("op", 4),
        ("args", 5),
    ])
    .await;
    let op = execute_and_capture(harness, row.clone()).await;
    // Outgoing `op.values` is the decoded wire form: QueryValue::Set
    // serializes as a MessagePack sequence, so `spec` arrives as a List.
    // Compare against the wire-visible expected form to prove the marker
    // survived into the outgoing values.
    assert_eq!(op.values.len(), 1, "$expr row must remain on values");
    assert!(
        op.records_idmsgpack.is_empty(),
        "$expr row must not be diverted into records_idmsgpack"
    );
    let expected = mpack!({ "sku": 1, "spec": [ { "$expr": { "op": "add", "args": [ 1, 1 ] } } ] });
    assert_eq!(op.values[0], expected);
}

/// A standalone `$ref` map is ordinary literal data (diverted to
/// `records_idmsgpack` like any literal row), while `$ref` nested in a `$fn`
/// argument is retained on `values` for the table-layer source-record
/// resolver.
#[tokio::test]
async fn standalone_ref_is_literal_but_fn_argument_ref_is_retained() {
    let literal_ref = mpack!({ "$ref": [ "other" ] });
    let literal_harness = harness(&[("$ref", 2), ("other", 3)]).await;
    let op = execute_and_capture(literal_harness, literal_ref.clone()).await;
    assert!(
        op.values.is_empty(),
        "standalone $ref row is literal and is diverted off values"
    );
    assert_eq!(op.records_idmsgpack.len(), 1);
    let literal_record =
        RecordView::new(op.records_idmsgpack[0].as_ref()).expect("literal ref record");
    let literal_ref_field = literal_record.get_by_id(2).expect("literal $ref key");
    let literal_ref_items = match literal_ref_field {
        shamir_types::record_view::RecordValue::Arr(seq) => seq,
        other => panic!("literal $ref stays a list value, got {other:?}"),
    };
    assert_eq!(
        literal_ref_items.len(),
        1,
        "literal $ref stays ordinary data"
    );
    match literal_ref_items.iter().next() {
        Some(shamir_types::record_view::RecordValue::Str(name)) => {
            assert_eq!(name.as_ref(), "other", "literal element remains data")
        }
        other => panic!("literal $ref element stays a string, got {other:?}"),
    }

    let row = mpack!({ "normalized": { "$fn": { "name": "strings/lower", "args": [ { "$ref": [ "email" ] } ] } } });
    let fn_harness = harness(&[
        ("normalized", 1),
        ("$fn", 2),
        ("name", 3),
        ("args", 4),
        ("$ref", 5),
        ("email", 6),
    ])
    .await;
    let op = execute_and_capture(fn_harness, row.clone()).await;
    assert_eq!(op.values, vec![row]);
    assert!(op.records_idmsgpack.is_empty());
}

/// CONTROL: a fully-literal row IS diverted — `values` empties and exactly
/// one id-keyed record lands in `records_idmsgpack`, keyed by the interned
/// ids of the field names.
#[tokio::test]
async fn rv_client_40b9d2c1_literal_row_diverted_to_records_idmsgpack() {
    let harness = harness(&[("sku", 1), ("qty", 2)]).await;
    let op = execute_and_capture(harness, mpack!({ "sku": 1, "qty": 2 })).await;
    assert!(op.values.is_empty(), "literal row must leave values");
    assert_eq!(op.records_idmsgpack.len(), 1);
    let view = RecordView::new(op.records_idmsgpack[0].as_ref()).expect("id-keyed record");
    assert_eq!(view.len(), 2);
    assert_eq!(view.get_by_id(1).expect("sku id 1").as_int(), Some(1));
    assert_eq!(view.get_by_id(2).expect("qty id 2").as_int(), Some(2));
}

/// CONTROL: a nested dollar-prefixed key that is NOT one of the five
/// executable marker names is ordinary user data — the whole record is
/// treated as literal and diverted into `records_idmsgpack`.
#[tokio::test]
async fn rv_client_81c7f9d4_non_marker_dollar_key_diverted() {
    let row = mpack!({ "sku": 1, "weird": [ { "$weird": 5 } ] });
    let harness = harness(&[("sku", 1), ("weird", 2), ("$weird", 3)]).await;
    let op = execute_and_capture(harness, row).await;
    assert!(op.values.is_empty(), "non-marker row must leave values");
    assert_eq!(op.records_idmsgpack.len(), 1);
    let view = RecordView::new(op.records_idmsgpack[0].as_ref()).expect("id-keyed record");
    assert_eq!(view.get_by_id(1).expect("sku id 1").as_int(), Some(1));
    assert!(
        view.get_by_id(2).is_some(),
        "weird id 2 holds the nested list"
    );
}

/// CONTROL (§9.4): a digit-looking field key `"42"` is interned/looked up as
/// its opaque STRING name, never as the integer 42. The outgoing id-keyed
/// record must be keyed by the FieldMap id assigned to the NAME `"42"` (11
/// here — deliberately different from 42) and `FieldMap::name_of` must map
/// that id back to `"42"`.
#[tokio::test]
async fn rv_client_e3a50b28_digit_key_42_interned_as_string_name() {
    let harness = harness(&[("42", 11)]).await;
    // §9.4: the interner treats "42" as an opaque string NAME with its own
    // id (11), distinct from the integer 42.
    assert_eq!(harness.client.resolve_field(DB, REPO, "42"), Some(11));
    assert_eq!(
        harness.client.field_name(DB, REPO, 11).as_deref(),
        Some("42")
    );
    let op = execute_and_capture(harness, mpack!({ "42": 7 })).await;
    assert!(op.values.is_empty());
    assert_eq!(op.records_idmsgpack.len(), 1);
    let view = RecordView::new(op.records_idmsgpack[0].as_ref()).expect("id-keyed record");
    assert_eq!(view.len(), 1);
    let value = view
        .get_by_id(11)
        .expect("key must be the id interned for the NAME \"42\"");
    assert_eq!(value.as_int(), Some(7));
    assert!(
        view.get_by_id(42).is_none(),
        "\"42\" must never be keyed by the numeric id 42"
    );
}
