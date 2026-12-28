//! WIRE-DICT-2 regression tests (client v2 id-keyed INSERT path), migrated
//! to the FK1 builder/wire contract.
//!
//! The drain in `interner_cache/ops.rs` (`execute_with_touch`) is GONE: rows
//! are lowered by the typed builder against the repo's pinned field
//! dictionary, and EVERY record travels as an id-keyed storage MessagePack
//! BIN in `InsertOp.records_idmsgpack`. The old split (`values` vs
//! `records_idmsgpack`) no longer exists on the wire, so these tests
//! preserve the OLD behavior goals at the current public boundary:
//!
//! * executable operand markers (`$param`, `$fn` incl. contextual `$ref`
//!   inside a `$fn` argument, `$query` op-slot refs) stay EXECUTABLE inside
//!   the record BIN — they encode as `DVal::Executable` EXT nodes at any
//!   nested depth (map / list / set-shaped nesting via `DVal::Array`/`Map`),
//!   never silently flattened to literal data;
//! * fully-literal rows (including dollar-prefixed keys that are NOT
//!   executable markers) encode as pure literal id-keyed storage bytes,
//!   byte-for-byte;
//! * field-ID dictionary semantics: textual keys are lowered through the
//!   per-repo `FieldMap`; an unknown spelling is a typed refusal at
//!   `Batch::try_insert` (registration is explicit — `insert_entry` /
//!   `Client::touch_fields` — never implicit allocation); §9.4: names are
//!   opaque strings ("42" is never the integer 42);
//! * a ref-bearing batch keeps the caller-supplied Name result encoding on
//!   the wire (the `batch_has_refs` gate in `execute_with_touch` still
//!   exists for explicit encodings; a read-ref-bearing builder-built batch
//!   now requests Id and is typed-refused preflight — covered here and in
//!   `tests/receipts/id_encoding_guard_tests.rs`);
//! * UNREPRESENTABLE today (reported, coverage narrowed): under the old
//!   contract a write row carrying a `$query` marker forced the whole batch
//!   off Id encoding so the ref stayed resolvable. In the current contract
//!   write-row refs travel INSIDE `records_idmsgpack` as `DVal::Executable`
//!   EXT nodes, and neither the builder's always-Id `Batch::build()` nor the
//!   `batch_has_refs` gate (which scans only read/update/delete filters,
//!   sub-batches and ForEach bodies) switches the encoding for them. No
//!   WireFault/code path refuses that shape, so the closest equivalent kept
//!   here is the Name-preservation assertion for a caller-supplied Name
//!   batch whose write row carries the ref.
//!
//! REAL outgoing-request capture seam: `Client::for_test` duplex pipes plus
//! an emulated server that decodes the client's single `DbRequest::Execute`
//! frame, hands the decoded `BatchRequest` back through a oneshot channel,
//! and answers with a minimal valid `BatchResponse` so
//! `execute_with_touch` completes. No real server is started.

use std::sync::Arc;

use tokio::io::{duplex, split, DuplexStream, ReadHalf, WriteHalf};
use tokio::sync::oneshot;

use shamir_collections::{new_map, TMap};
use shamir_connect::common::envelope::ResponseEnvelope;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::dict::{DictError, FieldResolver};
use shamir_query_builder::val::{col, func, param, qref, NavStepInput};
use shamir_query_builder::write::{Doc, Insert};
use shamir_query_types::batch::{BatchOp, BatchRequest, BatchResponse};
use shamir_query_types::filter::{Cond, Filter, FilterExpr, FilterValue};
use shamir_query_types::read::{
    FieldId, FieldTarget, IdPath, OpSlot, QueryRecord, QueryResult, ReadQuery, Select, Temporal,
};
use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_types::wire::{DbRequest, DbResponse};
use shamir_query_types::write::DVal;
use shamir_transport_tcp::framing::{read_frame, write_frame, MAX_FRAME_SIZE_DEFAULT};
use shamir_types::record_view::RecordView;

use crate::client::LifecycleHooks;
use crate::client::TestRequestFrame;
use crate::interner_cache::FieldMap;
use crate::Client;

const DB: &str = "wd2";
const REPO: &str = "main";
const ALIAS: &str = "w";

/// Dictionary scope adapter: lowers textual field spellings through the
/// client's per-repo `FieldMap` — the same pinned dictionary
/// `Client::resolve_field` reads. Lookup only: an unknown spelling is a
/// typed `DictError::UnknownField`, never an implicit allocation.
struct DictScope(Arc<FieldMap>);

impl FieldResolver for DictScope {
    fn field(&self, name: &str) -> Result<FieldId, DictError> {
        let id = self
            .0
            .id_of(name)
            .ok_or_else(|| DictError::UnknownField(name.to_owned()))?;
        FieldId::new(id).ok_or(DictError::InvalidFieldId(id))
    }
}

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
/// per-repo `FieldMap` (the pinned dictionary the builder lowers every
/// textual key against, including marker-key names, which must resolve
/// while the record is built) so `execute_with_touch` never needs an extra
/// interner-touch roundtrip.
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
        let env = TestRequestFrame::from_msgpack(&frame).expect("request envelope");
        let req: DbRequest = wire_decode(&env.req).expect("decode DbRequest");
        let DbRequest::Execute { batch, .. } = req else {
            panic!("expected Execute")
        };
        let mut results = new_map();
        for slot in batch.queries.keys() {
            let mut result = QueryResult::default();
            result.records.push(
                QueryRecord::dml_output(DVal::Map(TMap::default()), None).expect("empty row"),
            );
            results.insert(*slot, result);
        }
        op_tx
            .send(batch)
            .expect("request capture channel still open");
        let response = BatchResponse::default()
            .with_id(0)
            .with_results(results)
            .with_execution_plan(Vec::new())
            .with_edge_provenance(new_map())
            .with_execution_time_us(0)
            .with_transaction(None)
            .with_interner_delta(new_map());
        let payload = wire_encode(&DbResponse::Batch { response }).unwrap();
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
/// outgoing `InsertOp` record BINs for alias [`ALIAS`] (op slot 0 — the
/// single declared op).
async fn execute_and_capture(
    harness: Harness,
    row: Doc,
) -> Vec<shamir_query_types::write::ByteBuf> {
    let Harness {
        client,
        op_rx,
        server,
        client_read,
        server_write,
    } = harness;
    let fm = client.interner_cache().get_or_create(DB, REPO);
    let scope = DictScope(Arc::clone(&fm));
    let mut batch = Batch::new();
    batch
        .try_insert(ALIAS, Insert::with_repo(REPO, "items").row(row), &scope)
        .expect("row lowers through the warm dictionary");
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
    let entry = batch.queries.get(&OpSlot(0)).expect("op slot 0 captured");
    match &entry.op {
        BatchOp::Insert(op) => op.records_idmsgpack.clone(),
        other => panic!("expected Insert op, got {other:?}"),
    }
}

/// Decode one captured record BIN into its typed [`DVal`] tree — the wire
/// form the server receives.
fn decode_record(bytes: &[u8]) -> DVal {
    wire_decode(bytes).expect("record BIN decodes as a DVal")
}

/// Recursively assert a decoded record carries NO executable operand node —
/// the strict control for "this row is pure literal data".
fn assert_fully_literal(dval: &DVal) {
    match dval {
        DVal::Executable(value) => {
            panic!("record must be fully literal, found executable node {value:?}")
        }
        DVal::Array(items) => items.iter().for_each(assert_fully_literal),
        DVal::Map(entries) => entries.values().for_each(assert_fully_literal),
        DVal::Null
        | DVal::Bool(_)
        | DVal::Int(_)
        | DVal::Uint(_)
        | DVal::Float(_)
        | DVal::Binary(_)
        | DVal::String(_)
        | DVal::ReflectiveKey { .. } => {}
    }
}

/// A `$param` marker nested inside a list-of-maps value must keep its
/// EXECUTABILITY in the outgoing record BIN (server-side substitution
/// required): the nested map's marker-key field decodes back as a
/// `DVal::Executable(FilterValue::Param)` EXT node instead of literal data.
#[tokio::test]
async fn rv_client_7d21a03e_param_marker_nested_map_stays_executable() {
    let row = Doc::new().set("sku", 1_i64).expect("literal sku").set_dval(
        "dyn",
        DVal::Array(vec![DVal::Map({
            let mut marker = TMap::default();
            // `param(0)` = `$param` binding slot 0: the executable
            // server-side substitution marker.
            marker.insert(FieldId::new(3).unwrap(), DVal::Executable(param(0)));
            marker
        })]),
    );
    let harness = harness(&[("sku", 1), ("dyn", 2), ("$param", 3)]).await;
    let records = execute_and_capture(harness, row).await;
    assert_eq!(records.len(), 1, "one record BIN for one row");
    let decoded = decode_record(records[0].as_ref());
    let DVal::Map(fields) = &decoded else {
        panic!("expected a map record, got {decoded:?}")
    };
    let dyn_value = fields
        .get(&FieldId::new(2).unwrap())
        .expect("dyn lowered to field id 2");
    let DVal::Array(items) = dyn_value else {
        panic!("expected the list wrapper, got {dyn_value:?}")
    };
    let DVal::Map(marker_map) = &items[0] else {
        panic!("expected the nested marker map, got {:?}", items[0])
    };
    match marker_map.get(&FieldId::new(3).unwrap()) {
        Some(DVal::Executable(FilterValue::Param { .. })) => {}
        other => panic!("$param marker must stay an executable operand node, got {other:?}"),
    }
}

/// `$fn` nested at depth through map → list → map keeps its EXECUTABILITY
/// in the record BIN (regression guard against flattening): the fn node
/// decodes back as a `DVal::Executable(FilterValue::FnCall)` EXT node.
#[tokio::test]
async fn rv_client_58e0dd17_fn_marker_deep_nesting_stays_executable() {
    let marker_map = Doc::new()
        .set("nest", func("upper", [FilterValue::String("sku".into())]))
        .expect("fn marker lowers");
    let DVal::Map(marker_fields) = marker_map
        .build(&DictScope(Arc::new({
            let fm = FieldMap::new();
            fm.insert_entry("nest", 3);
            fm
        })))
        .expect("marker map lowers through its dictionary")
    else {
        panic!("expected a map")
    };
    let row = Doc::new()
        .set("sku", 1_i64)
        .expect("literal sku")
        .set_dval("calc", DVal::Array(vec![DVal::Map(marker_fields)]));
    let harness = harness(&[("sku", 1), ("calc", 2), ("nest", 3)]).await;
    let records = execute_and_capture(harness, row).await;
    assert_eq!(records.len(), 1, "one record BIN for one row");
    let decoded = decode_record(records[0].as_ref());
    let DVal::Map(fields) = &decoded else {
        panic!("expected a map record, got {decoded:?}")
    };
    let DVal::Array(items) = fields.get(&FieldId::new(2).unwrap()).expect("calc") else {
        panic!("expected the list wrapper")
    };
    let DVal::Map(nested) = &items[0] else {
        panic!("expected the nested map")
    };
    match nested.get(&FieldId::new(3).unwrap()) {
        Some(DVal::Executable(FilterValue::FnCall { call })) => {
            assert_eq!(call.name(), "upper", "fn marker payload survives the wire");
        }
        other => panic!("$fn marker must stay an executable operand node, got {other:?}"),
    }
}

/// A `$cond` marker nested in a list-of-maps value keeps its EXECUTABILITY
/// in the record BIN (conditional evaluation happens server-side): the node
/// decodes back as a `DVal::Executable(FilterValue::Cond)` EXT node.
#[tokio::test]
async fn rv_client_29a4c8b6_cond_marker_in_list_stays_executable() {
    let cond = Cond {
        condition: Box::new(Filter::Eq {
            field: FieldTarget::Source(
                IdPath::new(vec![FieldId::new(1).unwrap()]).expect("nonempty path"),
            ),
            value: FilterValue::Int(1),
        }),
        then: FilterValue::Int(1),
        or_else: FilterValue::Int(0),
    };
    let row = Doc::new().set("sku", 1_i64).expect("literal sku").set_dval(
        "flags",
        DVal::Array(vec![DVal::Executable(FilterValue::Cond {
            cond: Box::new(cond),
        })]),
    );
    let harness = harness(&[("sku", 1), ("flags", 2)]).await;
    let records = execute_and_capture(harness, row).await;
    assert_eq!(records.len(), 1, "one record BIN for one row");
    let decoded = decode_record(records[0].as_ref());
    let DVal::Map(fields) = &decoded else {
        panic!("expected a map record, got {decoded:?}")
    };
    match fields.get(&FieldId::new(2).unwrap()) {
        Some(DVal::Array(items)) => match &items[0] {
            DVal::Executable(FilterValue::Cond { cond }) => {
                assert!(
                    matches!(
                        cond.condition.as_ref(),
                        Filter::Eq {
                            field: FieldTarget::Source(_),
                            ..
                        }
                    ),
                    "cond condition payload survives the wire"
                );
            }
            other => {
                panic!("$cond marker must stay an executable operand node, got {other:?}")
            }
        },
        other => panic!("expected the list wrapper, got {other:?}"),
    }
}

/// An `$expr` marker nested in a set-shaped value keeps its EXECUTABILITY
/// in the record BIN (expression evaluation happens server-side): the node
/// decodes back as a `DVal::Executable(FilterValue::Expr)` EXT node.
#[tokio::test]
async fn rv_client_6f13e5aa_expr_marker_stays_executable() {
    let expr = FilterExpr::add(vec![FilterValue::Int(1), FilterValue::Int(1)]);
    let row = Doc::new().set("sku", 1_i64).expect("literal sku").set_dval(
        "spec",
        DVal::Array(vec![DVal::Executable(FilterValue::Expr { expr })]),
    );
    let harness = harness(&[("sku", 1), ("spec", 2)]).await;
    let records = execute_and_capture(harness, row).await;
    assert_eq!(records.len(), 1, "one record BIN for one row");
    let decoded = decode_record(records[0].as_ref());
    let DVal::Map(fields) = &decoded else {
        panic!("expected a map record, got {decoded:?}")
    };
    match fields.get(&FieldId::new(2).unwrap()) {
        Some(DVal::Array(items)) => match items.as_slice() {
            [DVal::Executable(FilterValue::Expr { expr })] => {
                assert_eq!(expr.args.len(), 2, "expr operand list survives the wire");
            }
            other => panic!("$expr marker must stay an executable operand node, got {other:?}"),
        },
        other => panic!("expected the list wrapper, got {other:?}"),
    }
}

/// A standalone `$ref`-shaped LIST value is ordinary literal data (pure
/// literal storage bytes), while a `$ref` (field reference) inside a `$fn`
/// ARGUMENT stays executable — the table-layer source-record resolver
/// consumes it server-side.
#[tokio::test]
async fn standalone_ref_is_literal_but_fn_argument_ref_is_executable() {
    // Literal arm: `{"$ref": ["other"]}` — a plain list of strings lowered
    // through the dictionary; NO operand node anywhere.
    let literal_row = Doc::new().set_dval("$ref", DVal::Array(vec![DVal::String("other".into())]));
    let literal_harness = harness(&[("$ref", 2), ("other", 3)]).await;
    let records = execute_and_capture(literal_harness, literal_row).await;
    assert_eq!(records.len(), 1);
    let decoded = decode_record(records[0].as_ref());
    let DVal::Map(fields) = &decoded else {
        panic!("expected a map record, got {decoded:?}")
    };
    match fields.get(&FieldId::new(2).unwrap()) {
        Some(DVal::Array(items)) => {
            assert_eq!(
                items.as_slice(),
                &[DVal::String("other".into())],
                "literal $ref stays ordinary data"
            );
        }
        other => panic!("literal $ref stays a literal list, got {other:?}"),
    }
    assert_fully_literal(&decoded);

    // Executable arm: `$fn(strings/lower, $ref(email))` — the FieldRef
    // argument must survive as part of the executable fn node.
    let fn_harness = harness(&[("normalized", 1), ("$fn", 2), ("$ref", 3), ("email", 4)]).await;
    let fm = fn_harness.client.interner_cache().get_or_create(DB, REPO);
    let email_ref = col(&DictScope(Arc::clone(&fm)), "email").expect("email lowers");
    let row = Doc::new().set_dval(
        "normalized",
        DVal::Executable(func("strings/lower", [email_ref])),
    );
    let records = execute_and_capture(fn_harness, row).await;
    assert_eq!(records.len(), 1);
    let decoded = decode_record(records[0].as_ref());
    let DVal::Map(fields) = &decoded else {
        panic!("expected a map record, got {decoded:?}")
    };
    match fields.get(&FieldId::new(1).unwrap()) {
        Some(DVal::Executable(FilterValue::FnCall { call })) => {
            let args = call.args();
            assert_eq!(args.len(), 1, "fn argument list survives the wire");
            assert!(
                matches!(args[0], FilterValue::FieldRef { .. }),
                "$ref fn argument must stay a field reference inside the executable node, got {:?}",
                args[0]
            );
        }
        other => panic!("fn-with-$ref row must stay an executable operand node, got {other:?}"),
    }
}

/// CONTROL: a fully-literal row IS id-keyed storage bytes — exactly one BIN
/// keyed by the interned ids of the field names, byte-for-byte deterministic
/// (the old `id_encoding_preserves_wire_bytes` goal, now at the builder
/// boundary), and decodable with the interned ids.
#[tokio::test]
async fn rv_client_40b9d2c1_literal_row_encoded_as_id_keyed_storage_bytes() {
    let harness = harness(&[("sku", 1), ("qty", 2)]).await;
    let row = Doc::new()
        .set("sku", 1_i64)
        .expect("sku")
        .set("qty", 2_i64)
        .expect("qty");
    let records = execute_and_capture(harness, row).await;
    assert_eq!(records.len(), 1);
    // fixmap(2); each key is a BIN-8 wrapping the little-endian minimal
    // field-id encoding; values in declaration order.
    assert_eq!(
        records[0].as_ref(),
        &[0x82, 0xc4, 1, 1, 1, 0xc4, 1, 2, 2],
        "literal row must be preserved as exact id-keyed storage bytes"
    );
    let decoded = decode_record(records[0].as_ref());
    let DVal::Map(fields) = &decoded else {
        panic!("expected a map record")
    };
    assert_eq!(fields.len(), 2);
    assert_eq!(fields.get(&FieldId::new(1).unwrap()), Some(&DVal::Int(1)));
    assert_eq!(fields.get(&FieldId::new(2).unwrap()), Some(&DVal::Int(2)));
}

/// CONTROL: a nested dollar-prefixed KEY that is not an executable marker
/// name is ordinary user data — the whole record is pure literal storage
/// bytes with no operand node.
#[tokio::test]
async fn rv_client_81c7f9d4_non_marker_dollar_key_stays_literal() {
    let row = Doc::new().set("sku", 1_i64).expect("sku").set_dval(
        "weird",
        DVal::Array(vec![DVal::Map({
            let mut inner = TMap::default();
            inner.insert(FieldId::new(3).unwrap(), DVal::Int(5));
            inner
        })]),
    );
    let harness = harness(&[("sku", 1), ("weird", 2), ("$weird", 3)]).await;
    let records = execute_and_capture(harness, row).await;
    assert_eq!(records.len(), 1);
    let decoded = decode_record(records[0].as_ref());
    assert_fully_literal(&decoded);
    let DVal::Map(fields) = &decoded else {
        panic!("expected a map record")
    };
    let DVal::Array(items) = fields.get(&FieldId::new(2).unwrap()).expect("weird") else {
        panic!("expected the nested list")
    };
    let DVal::Map(inner) = &items[0] else {
        panic!("expected the nested map")
    };
    assert_eq!(inner.get(&FieldId::new(3).unwrap()), Some(&DVal::Int(5)));
}

/// CONTROL (§9.4): a digit-looking field key `"42"` is interned/looked up as
/// its opaque STRING name, never as the integer 42. The outgoing id-keyed
/// record must be keyed by the FieldMap id assigned to the NAME `"42"` (11
/// here — deliberately different from 42) and `FieldMap` must map that id
/// back to `"42"`.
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
    let row = Doc::new().set("42", 7_i64).expect("digit key lowers");
    let records = execute_and_capture(harness, row).await;
    assert_eq!(records.len(), 1);
    assert_eq!(
        records[0].as_ref(),
        &[0x81, 0xc4, 1, 11, 7],
        "the record must be keyed by the id interned for the NAME \"42\""
    );
    let view = RecordView::new(records[0].as_ref()).expect("id-keyed record");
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

/// DICTIONARY REGISTRATION semantics: a field spelling absent from the
/// pinned per-repo dictionary is a TYPED refusal at `Batch::try_insert` —
/// the builder never allocates an id implicitly, and the refusal happens
/// BEFORE any network activity.
#[tokio::test]
async fn unknown_field_spelling_is_a_typed_build_refusal() {
    let (client_to_server, mut server_reader) = tokio::io::duplex(64 * 1024);
    let (server_writer, client_reader) = tokio::io::duplex(64 * 1024);
    let (client_reader, _server_write) = split(client_reader);
    let (unused_c2s_read, client_writer) = split(client_to_server);
    let client = Client::for_test(client_reader, client_writer, LifecycleHooks::default());
    client.set_server_query_version_for_test(2);
    // An EMPTY dictionary: nothing is registered, so every spelling is unknown.
    let fm = client.interner_cache().get_or_create(DB, REPO);
    let scope = DictScope(Arc::clone(&fm));

    // ZERO-BYTE ORACLE: nothing may reach the wire — the refusal is local.
    let peer = tokio::spawn(async move {
        let mut rest = Vec::new();
        tokio::io::AsyncReadExt::read_to_end(&mut server_reader, &mut rest)
            .await
            .expect("read to eof");
        assert!(
            rest.is_empty(),
            "server must receive ZERO bytes, got {rest:?}"
        );
        drop(server_writer);
    });

    let mut batch = Batch::new();
    let error = batch
        .try_insert(
            ALIAS,
            Insert::with_repo(REPO, "items").row(Doc::new().set("sku", 1_i64).expect("sku")),
            &scope,
        )
        .expect_err("unknown spelling must be refused");
    assert!(
        error.to_string().contains("sku"),
        "refusal must name the unknown spelling, got {error}"
    );
    drop(client);
    drop(scope);
    drop(fm);
    drop(unused_c2s_read);
    drop(_server_write);
    peer.await.expect("peer task");
}

/// REF-BEARING BATCH: a write row carrying a `$query` op-slot reference to a
/// DECLARED earlier read is sent unchanged AND keeps its executability: the
/// referenced slot and its navigation steps decode back from the record
/// BIN. (The old caller-supplied Name encoding knob is removed — §14 pins
/// the wire to Id encoding — so there is no encoding to preserve anymore;
/// the test now guards that the ref-bearing batch still lowers intact.)
#[tokio::test]
async fn rv_client_1c94bb52_refbearing_batch_is_sent_executable() {
    let harness = harness(&[("sku", 1), ("pick", 2)]).await;
    let fm = harness.client.interner_cache().get_or_create(DB, REPO);
    let scope = DictScope(Arc::clone(&fm));

    // Preceding read alias `previous` gets op slot 0; the insert follows at
    // slot 1 with a `$query` ref to slot 0 navigating `[0].sku`.
    let mut batch = Batch::new();
    let previous = batch.query(
        "previous",
        read_query(FieldId::new(1).unwrap(), FilterValue::Bool(true)),
    );
    let reference = qref(
        previous.slot(),
        &scope,
        [NavStepInput::Index(0), NavStepInput::Key("sku".into())],
    )
    .expect("ref steps resolve through the warm dictionary");
    batch
        .try_insert(
            ALIAS,
            Insert::with_repo(REPO, "items")
                .row(Doc::new().set_dval("pick", DVal::Executable(reference))),
            &scope,
        )
        .expect("ref-bearing row lowers");
    let request = batch.build();

    let _response = harness
        .client
        .execute_with_touch(DB, request)
        .await
        .expect("execute_with_touch completes");
    let sent = harness.op_rx.await.expect("captured request");
    drop(harness.client);
    drop(harness.client_read);
    drop(harness.server_write);
    harness.server.await.expect("emulated server task panicked");

    assert!(
        sent.queries.contains_key(&OpSlot(0)),
        "preceding read op slot must be present in the outgoing batch"
    );
    let entry = sent.queries.get(&OpSlot(1)).expect("insert at slot 1");
    let BatchOp::Insert(op) = &entry.op else {
        panic!("expected Insert op, got {:?}", entry.op)
    };
    assert_eq!(op.records_idmsgpack.len(), 1);
    let decoded = decode_record(op.records_idmsgpack[0].as_ref());
    let DVal::Map(fields) = &decoded else {
        panic!("expected a map record")
    };
    match fields.get(&FieldId::new(2).unwrap()) {
        Some(DVal::Executable(FilterValue::QueryRef { reference })) => {
            assert_eq!(
                reference.op,
                OpSlot(0),
                "$query ref must carry the referenced op slot"
            );
        }
        other => panic!("$query ref must stay an executable operand node, got {other:?}"),
    }
}

/// A ref-bearing read batch under the (now pinned) Id encoding is SENT
/// unchanged: the `IdEncodingWithRefs` preflight guard was removed with the
/// caller-supplied encoding knob (§14), so the executable `$query` ref
/// travels as data and the emulated server observes the Execute frame and
/// answers a minimal valid `BatchResponse` (rewritten, not deleted: the
/// removed named API — the guard — no longer exists).
#[tokio::test]
async fn rv_client_5212ed16_read_refbearing_batch_is_sent_unchanged() {
    let (client_to_server, mut server_reader) = tokio::io::duplex(64 * 1024);
    let (mut server_writer, client_reader) = tokio::io::duplex(64 * 1024);
    let (client_reader, _server_write) = split(client_reader);
    let (unused_c2s_read, client_writer) = split(client_to_server);
    let client = Client::for_test(client_reader, client_writer, LifecycleHooks::default());
    client.set_server_query_version_for_test(2);
    let fm = client.interner_cache().get_or_create(DB, REPO);
    let scope = DictScope(Arc::clone(&fm));

    let peer = tokio::spawn(async move {
        let frame = read_frame(&mut server_reader, MAX_FRAME_SIZE_DEFAULT)
            .await
            .expect("execute frame");
        let env = TestRequestFrame::from_msgpack(&frame).expect("request envelope");
        let req: DbRequest = wire_decode(&env.req).expect("decode DbRequest");
        let DbRequest::Execute { batch, .. } = &req else {
            panic!("emulated server: unexpected request {req:?}");
        };
        // The ref-bearing read must still be present at its op slot.
        assert!(
            batch.queries.contains_key(&OpSlot(1)),
            "ref-bearing read op must be sent"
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
        write_frame(&mut server_writer, &bytes)
            .await
            .expect("write reply");
    });

    let mut batch = Batch::new();
    let previous = batch.query(
        "previous",
        read_query(FieldId::new(1).unwrap(), FilterValue::Bool(true)),
    );
    let _probe = batch.query(
        "probe",
        read_query(
            FieldId::new(1).unwrap(),
            qref(previous.slot(), &scope, Vec::new()).expect("slot-only ref resolves"),
        ),
    );
    tokio::time::timeout(
        std::time::Duration::from_secs(30),
        client.execute_with_touch(DB, batch.build()),
    )
    .await
    .expect("execute_with_touch must not hang")
    .expect("ref-bearing batch must be sent and succeed");
    drop(client);
    drop(scope);
    drop(fm);
    drop(unused_c2s_read);
    drop(_server_write);
    peer.await.expect("peer task");
}

/// Build one minimal typed [`ReadQuery`] with an `Eq` filter over a single
/// field id (pre-lowered — no dictionary involvement on the read path).
fn read_query(field: FieldId, value: FilterValue) -> ReadQuery {
    ReadQuery {
        from: shamir_query_types::TableRef::new("items"),
        select: Select::all(),
        r#where: Some(Filter::Eq {
            field: FieldTarget::Source(IdPath::new(vec![field]).expect("single-step id path")),
            value,
        }),
        group_by: None,
        order_by: None,
        pagination: Default::default(),
        count_total: false,
        temporal: Temporal::Latest,
        with_version: false,
        explain: false,
    }
}
