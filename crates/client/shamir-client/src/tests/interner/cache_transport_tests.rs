//! Client-side interner field-map cache over the FAKE transport
//! (`Client::for_test` duplex pipes + an emulated server that decodes and
//! answers real frames): dump retry after a protocol error, touch-response
//! validation, sparse-touch refresh-cursor semantics, per-repo
//! de-intering, and the cold-dump stampede guard.

use std::pin::pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use futures::future::join_all;
use futures::poll;
use shamir_collections::{new_map, TMap};
use shamir_connect::common::envelope::ResponseEnvelope;
use shamir_connect::common::wire::RepoDictionarySnapshot;
use shamir_query_builder::batch::Batch;
use shamir_query_builder::write::doc;
use shamir_query_builder::write::FieldResolver;
use shamir_query_types::admin::{DictionaryDumpReceipt, DictionaryReceipt, DictionaryTouchReceipt};
use shamir_query_types::batch::{BatchOp, BatchResponse};
use shamir_query_types::read::{OpSlot, QueryRecord, QueryResult, TypedReplyDto};
use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_types::wire::{DbRequest, DbResponse};
use shamir_query_types::write::DVal;
use shamir_transport_tcp::framing::{read_frame, write_frame, MAX_FRAME_SIZE_DEFAULT};
use shamir_types::types::value::Value;
use tokio::io::{duplex, split};
use tokio::sync::oneshot;

/// Always-resolving dictionary scope (FNV-1a of the spelling, mirroring the
/// query-builder test dictionary): rows are lowered through the fixture
/// scope explicitly, as the typed builder contract requires.
struct FixtureDict;

impl shamir_query_builder::dict::FieldResolver for FixtureDict {
    fn field(
        &self,
        name: &str,
    ) -> Result<shamir_query_types::read::FieldId, shamir_query_builder::dict::DictError> {
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for byte in name.bytes() {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
        shamir_query_types::read::FieldId::new(hash)
            .ok_or(shamir_query_builder::dict::DictError::InvalidFieldId(hash))
    }
}

/// The interner id [`FixtureDict`] assigns to `name` (FNV-1a of the
/// spelling) — used to key fixture rows so the client resolves them
/// through the warmed per-repo `FieldMap`.
fn fd(name: &str) -> u64 {
    FixtureDict
        .field(name)
        .expect("fixture name resolves")
        .get()
}

/// Build a wire-legal numeric tag-22 row (DML output shape) whose id-keyed
/// map carries the given literal fields under their fixture-dictionary
/// ids, so the client resolves the keys through the warmed `FieldMap`.
fn dml_row(fields: Vec<(&str, DVal)>) -> QueryRecord {
    let mut map = TMap::default();
    for (name, value) in fields {
        map.insert(
            shamir_query_types::read::FieldId::new(fd(name)).expect("valid fixture id"),
            value,
        );
    }
    QueryRecord::dml_output(DVal::Map(map), None).expect("literal fixture row")
}

use crate::client::LifecycleHooks;
use crate::client::TestRequestFrame;
use crate::Client;

/// The dictionary incarnation the fixture replies are fenced on.
const INC: [u8; 16] = [7; 16];

/// Seed the dictionary cache with the fixture incarnation. A real caller
/// learns the Inc from the authorization-delivered snapshot (FK1-D §1) or
/// a first dump; the touch/refresh requests fence on exactly that Inc.
fn seed_inc(client: &Client, db: &str, repo: &str) {
    client
        .dictionary_cache()
        .apply_snapshots(&[RepoDictionarySnapshot {
            database: db.to_owned(),
            repo: repo.to_owned(),
            incarnation: INC,
            watermark: 0,
            complete: true,
            entries: Vec::new(),
        }])
        .expect("fixture snapshot applies");
}

/// Build the typed dump reply record 21 kind 60
/// (`{0:60, 1:Inc, 2:W, 3:[[F,name]…]}`).
fn dump_record(incarnation: [u8; 16], watermark: u64, entries: &[(u64, &str)]) -> QueryRecord {
    QueryRecord::TypedReply(Box::new(TypedReplyDto::DictionaryReceipt(
        DictionaryReceipt::Dump(DictionaryDumpReceipt {
            incarnation,
            watermark,
            entries: entries
                .iter()
                .map(|(id, name)| (*id, (*name).to_owned()))
                .collect(),
        }),
    )))
}

/// Build the typed touch reply record 21 kind 61
/// (`{0:61, 1:Inc, 2:observed_high, 3:[F…]}` in exact request order).
fn touch_record(incarnation: [u8; 16], observed_high: u64, ids: &[u64]) -> QueryRecord {
    QueryRecord::TypedReply(Box::new(TypedReplyDto::DictionaryReceipt(
        DictionaryReceipt::Touch(DictionaryTouchReceipt {
            incarnation,
            observed_high,
            ids: ids.to_vec(),
        }),
    )))
}

#[tokio::test]
async fn rv_client_4beb304c_real_dump_retry_after_protocol_error() {
    let (c2s_client, mut c2s_server) = duplex(64 * 1024);
    let (mut s2c_server, c2s_client_reader) = duplex(64 * 1024);
    let (client_reader, _server_write) = split(c2s_client_reader);
    let (_client_read, client_writer) = split(c2s_client);
    let client = Client::for_test(client_reader, client_writer, LifecycleHooks::default());
    let server = tokio::spawn(async move {
        for attempt in 0..2 {
            let frame = read_frame(&mut c2s_server, MAX_FRAME_SIZE_DEFAULT)
                .await
                .unwrap();
            let env = TestRequestFrame::from_msgpack(&frame).unwrap();
            let req: DbRequest = wire_decode(&env.req).unwrap();
            let DbRequest::Execute { batch, .. } = req else {
                panic!("expected Execute")
            };
            let alias = *batch.queries.keys().next().unwrap();
            let mut result = QueryResult::default();
            if attempt == 1 {
                result
                    .records
                    .push(dump_record(INC, 2, &[(1, "sku"), (2, "qty")]));
            }
            let mut results = new_map();
            results.insert(alias, result);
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
        }
    });
    assert!(client.dump_repo("ic", "main").await.is_err());
    client
        .dump_repo("ic", "main")
        .await
        .expect("retry dump succeeds");
    assert!(client
        .interner_cache()
        .get_or_create("ic", "main")
        .is_populated());
    drop(client);
    drop(_client_read);
    drop(_server_write);
    server.await.unwrap();
}

#[tokio::test]
async fn rv_client_2b10814d_real_touch_count_mismatch_caches_nothing() {
    let (c2s_client, mut c2s_server) = duplex(64 * 1024);
    let (mut s2c_server, c2s_client_reader) = duplex(64 * 1024);
    let (client_reader, _server_write) = split(c2s_client_reader);
    let (_client_read, client_writer) = split(c2s_client);
    let client = Client::for_test(client_reader, client_writer, LifecycleHooks::default());
    seed_inc(&client, "ic", "main");
    let server = tokio::spawn(async move {
        let frame = read_frame(&mut c2s_server, MAX_FRAME_SIZE_DEFAULT)
            .await
            .unwrap();
        let env = TestRequestFrame::from_msgpack(&frame).unwrap();
        // §B.4 fail-closed: the reply carries TWO ids for ONE requested
        // name — a count mismatch is refused and nothing is cached.
        let mut result = QueryResult::default();
        result.records.push(touch_record(INC, 9, &[9, 7]));
        let mut results = new_map();
        results.insert(OpSlot(0), result);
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
    // Pre-cache an unrelated name: the refused touch must leave it intact
    // (real assertion: "other" is present before AND after).
    client
        .interner_cache()
        .get_or_create("ic", "main")
        .insert_sparse_entry("other", 3);
    let result = client.touch_fields("ic", "main", &["wanted"]).await;
    assert!(matches!(
        result,
        Err(crate::error::ClientError::Protocol(message))
            if message.contains("requested names")
    ));
    assert_eq!(client.resolve_field("ic", "main", "other"), Some(3));
    assert!(client.resolve_field("ic", "main", "wanted").is_none());
    drop(client);
    drop(_client_read);
    drop(_server_write);
    server.await.unwrap();
}

#[tokio::test]
async fn touch_without_cached_incarnation_is_refused_before_sending() {
    let (c2s_client, _c2s_server) = duplex(64 * 1024);
    let (_s2c_server, c2s_client_reader) = duplex(64 * 1024);
    let (client_reader, _server_write) = split(c2s_client_reader);
    let (_client_read, client_writer) = split(c2s_client);
    let client = Client::for_test(client_reader, client_writer, LifecycleHooks::default());
    // No dump and no auth snapshot: the cache knows no Inc to fence on, so
    // the touch is refused BEFORE any request is sent.
    let result = client.touch_fields("ic", "main", &["wanted"]).await;
    assert!(
        matches!(
            &result,
            Err(crate::error::ClientError::NotSent(message))
                if message.contains("no dictionary incarnation known")
        ),
        "{result:?}"
    );
    assert!(client.resolve_field("ic", "main", "wanted").is_none());
    drop(client);
    drop(_client_read);
    drop(_server_write);
}

#[tokio::test]
async fn rv_client_3594376f_real_sparse_touch_does_not_advance_refresh_cursor() {
    let (c2s_client, mut c2s_server) = duplex(64 * 1024);
    let (mut s2c_server, c2s_client_reader) = duplex(64 * 1024);
    let (client_reader, _server_write) = split(c2s_client_reader);
    let (_client_read, client_writer) = split(c2s_client);
    let client = Client::for_test(client_reader, client_writer, LifecycleHooks::default());
    seed_inc(&client, "ic", "main");
    let server = tokio::spawn(async move {
        for attempt in 0..2 {
            let frame = read_frame(&mut c2s_server, MAX_FRAME_SIZE_DEFAULT)
                .await
                .unwrap();
            let env = TestRequestFrame::from_msgpack(&frame).unwrap();
            let req: DbRequest = wire_decode(&env.req).unwrap();
            let DbRequest::Execute { batch, .. } = req else {
                panic!("expected Execute")
            };
            if attempt == 1 {
                let BatchOp::InternerDump(op) = &batch.queries.values().next().unwrap().op else {
                    panic!("refresh should send InternerDump")
                };
                assert_eq!(op.since, Some(0), "refresh uses complete cursor 0");
                assert_eq!(
                    op.incarnation,
                    Some(INC),
                    "refresh fences on the cached Inc"
                );
            }
            let alias = *batch.queries.keys().next().unwrap();
            let mut result = QueryResult::default();
            if attempt == 0 {
                result.records.push(touch_record(INC, 8, &[8]));
            } else {
                result.records.push(dump_record(
                    INC,
                    8,
                    &[
                        (1, "older"),
                        (2, "f2"),
                        (3, "f3"),
                        (4, "f4"),
                        (5, "f5"),
                        (6, "f6"),
                        (7, "f7"),
                        (8, "sparse"),
                    ],
                ));
            }
            let mut results = new_map();
            results.insert(alias, result);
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
        }
    });
    client
        .touch_fields("ic", "main", &["sparse"])
        .await
        .unwrap();
    let fm = client.interner_cache().get_or_create("ic", "main");
    assert_eq!(fm.epoch(), 0);
    assert_eq!(fm.observed_epoch(), 8);
    // touch_fields must update the DictionaryCache mirror behind
    // repo_scope immediately (no wait for the next dump).
    let scope = client
        .repo_scope("ic", "main")
        .expect("dictionary scope stays available");
    assert_eq!(
        scope.inner().field("sparse").ok().map(|id| id.get()),
        Some(8),
        "touched name is visible to the builder scope before any dump"
    );
    client.refresh_repo("ic", "main").await.unwrap();
    assert_eq!(fm.epoch(), 8);
    assert_eq!(client.resolve_field("ic", "main", "older"), Some(1));
    drop(client);
    drop(_client_read);
    drop(_server_write);
    server.await.unwrap();
}

#[tokio::test]
async fn rv_client_f2bd01c0_real_execute_with_touch_deinterns_by_repo() {
    let (c2s_client, mut c2s_server) = duplex(64 * 1024);
    let (mut s2c_server, c2s_client_reader) = duplex(64 * 1024);
    let (client_reader, _server_write) = split(c2s_client_reader);
    let (_client_read, client_writer) = split(c2s_client);
    let client = Client::for_test(client_reader, client_writer, LifecycleHooks::default());
    client
        .interner_cache()
        .get_or_create("ic", "repo_a")
        .insert_entry("alpha", 7);
    client
        .interner_cache()
        .get_or_create("ic", "repo_b")
        .insert_entry("beta", 7);
    client.set_server_query_version_for_test(2);
    let server = tokio::spawn(async move {
        let frame = read_frame(&mut c2s_server, MAX_FRAME_SIZE_DEFAULT)
            .await
            .unwrap();
        let env = TestRequestFrame::from_msgpack(&frame).unwrap();
        let req: DbRequest = wire_decode(&env.req).unwrap();
        let DbRequest::Execute { .. } = req else {
            panic!("expected Execute")
        };
        let mut results = new_map();
        for (slot, id_value) in [(0u64, 1), (1, 2)] {
            let mut result = QueryResult::default();
            // Numeric tag-22 row keyed by the INTERNER id 7 (the shared id
            // both repos map to a different spelling) — the de-intern path
            // resolves it per repo.
            let mut keyed = TMap::default();
            keyed.insert(
                shamir_query_types::read::FieldId::new(7).expect("valid id"),
                DVal::Int(id_value),
            );
            result
                .records
                .push(QueryRecord::dml_output(DVal::Map(keyed), None).expect("id-keyed row"));
            results.insert(OpSlot(slot), result);
        }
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
    let mut batch = Batch::new();
    let scope = FixtureDict;
    batch
        .try_insert(
            "a",
            shamir_query_builder::write::Insert::with_repo("repo_a", "items")
                .row(doc().set_dval("alpha", DVal::Int(1))),
            &scope,
        )
        .expect("literal fixture insert lowers through the fixture dictionary");
    batch
        .try_insert(
            "b",
            shamir_query_builder::write::Insert::with_repo("repo_b", "items")
                .row(doc().set_dval("beta", DVal::Int(2))),
            &scope,
        )
        .expect("literal fixture insert lowers through the fixture dictionary");
    let response = client
        .execute_with_touch("ic", batch.build())
        .await
        .unwrap();
    let row_a = response.results.get(&OpSlot(0)).unwrap().records[0].as_value();
    let row_b = response.results.get(&OpSlot(1)).unwrap().records[0].as_value();
    assert_eq!(row_a.get("alpha"), Some(&Value::Int(1)));
    assert_eq!(row_b.get("beta"), Some(&Value::Int(2)));
    drop(client);
    drop(_client_read);
    drop(_server_write);
    server.await.unwrap();
}

/// #2196: a batch carrying an `on_conflict` (get-or-create) insert must NOT
/// pre-touch its field names (a conflict candidate may carry brand-new
/// fields — touching them would persist interner mappings before any server
/// write). REAL frame oracle: the emulated server panics on any
/// `interner_touch` frame and asserts the insert keeps its record on
/// `values` (the old result-encoding request knob is removed — §14).
#[tokio::test]
async fn rv_client_2f6c51ab_real_execute_with_touch_onconflict_no_touch_no_id_encoding() {
    let (c2s_client, mut c2s_server) = duplex(64 * 1024);
    let (mut s2c_server, c2s_client_reader) = duplex(64 * 1024);
    let (client_reader, _server_write) = split(c2s_client_reader);
    let (_client_read, client_writer) = split(c2s_client);
    let client = Client::for_test(client_reader, client_writer, LifecycleHooks::default());
    // NOTE: the cache is deliberately NOT pre-touched by the op (the server
    // panics on any interner_touch frame). The RESPONSE row, however, is a
    // numeric id-keyed row, so the key spellings are warmed to let the
    // client resolve "sku"/"_id" back to names when decoding it.
    let fm_warm = client.interner_cache().get_or_create("ic", "main");
    fm_warm.insert_sparse_entry("sku", fd("sku"));
    fm_warm.insert_sparse_entry("_id", fd("_id"));
    client.set_server_query_version_for_test(2);
    let server = tokio::spawn(async move {
        let frame = read_frame(&mut c2s_server, MAX_FRAME_SIZE_DEFAULT)
            .await
            .unwrap();
        let env = TestRequestFrame::from_msgpack(&frame).unwrap();
        let req: DbRequest = wire_decode(&env.req).unwrap();
        let DbRequest::Execute { batch, .. } = req else {
            panic!("expected Execute")
        };
        for entry in batch.queries.values() {
            if let BatchOp::InternerTouch(_) = &entry.op {
                panic!("#2196: on-conflict candidate must not trigger an interner_touch");
            }
            if let BatchOp::Insert(op) = &entry.op {
                assert!(
                    op.on_conflict.is_some(),
                    "expected the on_conflict insert op"
                );
                assert_eq!(
                    op.records_idmsgpack.len(),
                    1,
                    "the conflict candidate row is lowered by the builder"
                );
                // Name-keyed response row, as the legacy default path returns,
                // emitted as a numeric id-keyed row (the wire refuses name-keyed
                // `Direct` rows); the client resolves the ids via the warmed
                // per-repo `FieldMap`.
                let mut result = QueryResult::default();
                result.records.push(dml_row(vec![
                    ("sku", DVal::String("x".into())),
                    ("_id", DVal::String("row-1".into())),
                ]));
                let mut results = new_map();
                results.insert(OpSlot(0), result);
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
                return;
            }
        }
        panic!("expected an insert Execute frame");
    });
    let mut batch = Batch::new();
    let scope = FixtureDict;
    batch
        .try_insert(
            "a",
            shamir_query_builder::write::Insert::with_repo("main", "items")
                .row(doc().set_dval("sku", DVal::String("x".to_owned())))
                .on_conflict_select(&scope, ["sku"])
                .expect("conflict target resolves through the fixture dictionary"),
            &scope,
        )
        .expect("literal fixture insert lowers through the fixture dictionary");
    let response = client
        .execute_with_touch("ic", batch.build())
        .await
        .unwrap();
    let row = response.results.get(&OpSlot(0)).unwrap().records[0].as_value();
    assert_eq!(row.get("sku"), Some(&Value::Str("x".into())));
    assert_eq!(row.get("_id"), Some(&Value::Str("row-1".into())));
    drop(client);
    drop(_client_read);
    drop(_server_write);
    server.await.unwrap();
}

/// #2196 regression: a caller-supplied `Id` setting on an on-conflict batch
/// is preserved. The skipped conflict operation remains name-keyed on
/// `values`, and preflight permits it because it has no refs. The mock returns
/// no rows: this test is specifically about the outgoing Execute frame and
/// must not require an interner field map to decode an `IdBytes` response.
#[tokio::test]
async fn rv_client_caller_id_onconflict_preserves_encoding_without_touch() {
    let (c2s_client, mut c2s_server) = duplex(64 * 1024);
    let (mut s2c_server, c2s_client_reader) = duplex(64 * 1024);
    let (client_reader, _server_write) = split(c2s_client_reader);
    let (_client_read, client_writer) = split(c2s_client);
    let client = Client::for_test(client_reader, client_writer, LifecycleHooks::default());
    client.set_server_query_version_for_test(2);
    let server = tokio::spawn(async move {
        let frame = read_frame(&mut c2s_server, MAX_FRAME_SIZE_DEFAULT)
            .await
            .unwrap();
        let env = TestRequestFrame::from_msgpack(&frame).unwrap();
        let req: DbRequest = wire_decode(&env.req).unwrap();
        let DbRequest::Execute { batch, .. } = req else {
            panic!("expected Execute")
        };
        let op = batch
            .queries
            .values()
            .find_map(|entry| match &entry.op {
                BatchOp::InternerTouch(_) => panic!("on-conflict candidate must not trigger touch"),
                BatchOp::Insert(op) => Some(op),
                _ => None,
            })
            .expect("expected on_conflict insert");
        assert!(op.on_conflict.is_some());
        assert_eq!(op.records_idmsgpack.len(), 1);

        let response = BatchResponse::default()
            .with_id(0)
            .with_results(new_map())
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

    let mut batch = Batch::new();
    let scope = FixtureDict;
    batch
        .try_insert(
            "a",
            shamir_query_builder::write::Insert::with_repo("main", "items")
                .row(doc().set_dval("sku", DVal::String("x".to_owned())))
                .on_conflict_select(&scope, ["sku"])
                .expect("conflict target resolves through the fixture dictionary"),
            &scope,
        )
        .expect("literal fixture insert lowers through the fixture dictionary");
    let batch = batch.build();
    client.execute_with_touch("ic", batch).await.unwrap();

    drop(client);
    drop(_client_read);
    drop(_server_write);
    server.await.unwrap();
}

/// callers on a never-dumped repo must coalesce onto the per-`FieldMap`
/// `OnceCell` stampede guard. REAL frame-count oracle: the client runs over
/// `Client::for_test` duplex pipes and an emulated server decodes every
/// client→server frame, counts the `interner_dump` Execute requests and
/// replies with a valid dump response the parser accepts.
///
/// REVERT ORACLE: reverting the OnceCell stampede guard in
/// `FieldMap::ensure_populated` (fetching unconditionally) makes the count 8
/// and this test fails.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn rv_client_47644b74_concurrent_cold_dump_single_fetch() {
    // client→server: the client writes; the emulated server reads.
    let (c2s_client_side, mut c2s_server_side) = duplex(64 * 1024);
    // server→client: the emulated server writes; the client reads.
    let (s2c_client_side, mut s2c_server_side) = duplex(512 * 1024);
    let (client_reader, _unused_s2c_write) = split(s2c_client_side);
    let (_unused_c2s_read, client_writer) = split(c2s_client_side);
    let client = Client::for_test(client_reader, client_writer, LifecycleHooks::default());

    let dumps_seen = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&dumps_seen);
    // Withhold the first reply until every caller has been polled once, so
    // all 8 overlap the in-flight dump (join_all polls sequentially; a reply
    // landing inside the first caller's first poll would make the rest
    // legitimate post-population re-dumps).
    let (release_tx, release_rx) = oneshot::channel::<()>();
    let mut release_rx = Some(release_rx);
    let server = tokio::spawn(async move {
        loop {
            let frame = match read_frame(&mut c2s_server_side, MAX_FRAME_SIZE_DEFAULT).await {
                Ok(f) => f,
                Err(_) => break, // client dropped — connection over
            };
            let env = TestRequestFrame::from_msgpack(&frame).expect("request envelope");
            let req: DbRequest = wire_decode(&env.req).expect("decode DbRequest");
            let DbRequest::Execute { batch, .. } = &req else {
                panic!("emulated server: unexpected request {req:?}");
            };
            let mut dump_alias = None;
            for (alias, entry) in &batch.queries {
                if matches!(entry.op, BatchOp::InternerDump(_)) {
                    dump_alias = Some(*alias);
                }
            }
            let Some(alias) = dump_alias else {
                panic!("emulated server: unexpected non-dump request {req:?}");
            };
            seen.fetch_add(1, Ordering::SeqCst);
            if let Some(rx) = release_rx.take() {
                rx.await.expect("release gate dropped");
            }

            // Craft a valid dump reply the client parser accepts: the typed
            // record 21 kind 60. The dumped ENTRIES (sku/qty) stay cold —
            // that is what the dump populates.
            let mut result = QueryResult::default();
            result
                .records
                .push(dump_record(INC, 2, &[(1, "sku"), (2, "qty")]));
            let mut results = new_map();
            results.insert(alias, result);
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
            write_frame(&mut s2c_server_side, &bytes)
                .await
                .expect("write reply");
        }
    });

    // 8 concurrent COLD dump_repo callers (futures created BEFORE polling).
    let dumps: Vec<_> = (0..8).map(|_| client.dump_repo("ic", "main")).collect();
    {
        let mut all = pin!(join_all(dumps));
        // One pass: each caller enters ensure_populated while the reply is withheld.
        assert!(poll!(all.as_mut()).is_pending());
        release_tx.send(()).expect("server task alive");
        for r in all.await {
            r.expect("concurrent cold dump must not fail");
        }
    }

    // THE frame-count oracle: exactly ONE dump request reached the server.
    assert_eq!(
        dumps_seen.load(Ordering::SeqCst),
        1,
        "OnceCell stampede guard must coalesce 8 cold dumps into ONE fetch"
    );

    // Convergence: all dumped entries resolve consistently.
    let sku = client
        .resolve_field("ic", "main", "sku")
        .expect("sku resolved from the coalesced dump");
    assert_eq!(client.field_name("ic", "main", sku).as_deref(), Some("sku"));
    let qty = client
        .resolve_field("ic", "main", "qty")
        .expect("qty resolved from the coalesced dump");
    assert_eq!(client.field_name("ic", "main", qty).as_deref(), Some("qty"));

    drop(client);
    // A split duplex only reaches EOF once BOTH halves are gone: release the
    // test-held read half so the emulated server sees the connection end.
    drop(_unused_c2s_read);
    drop(_unused_s2c_write);
    server.await.expect("emulated server task panicked");
}

/// §B.3: a delta refresh reply whose Inc does not match the requested
/// incarnation fence is a typed protocol error and leaves the cache untouched.
#[tokio::test]
async fn refresh_with_wrong_reply_incarnation_is_typed_protocol_error() {
    let (c2s_client, mut c2s_server) = duplex(64 * 1024);
    let (mut s2c_server, c2s_client_reader) = duplex(64 * 1024);
    let (client_reader, _server_write) = split(c2s_client_reader);
    let (_client_read, client_writer) = split(c2s_client);
    let client = Client::for_test(client_reader, client_writer, LifecycleHooks::default());
    seed_inc(&client, "ic", "main");
    const WRONG_INC: [u8; 16] = [9; 16];
    let server = tokio::spawn(async move {
        let frame = read_frame(&mut c2s_server, MAX_FRAME_SIZE_DEFAULT)
            .await
            .unwrap();
        let env = TestRequestFrame::from_msgpack(&frame).unwrap();
        let req: DbRequest = wire_decode(&env.req).unwrap();
        let DbRequest::Execute { batch, .. } = req else {
            panic!("expected Execute")
        };
        let alias = *batch.queries.keys().next().unwrap();
        match &batch.queries.values().next().unwrap().op {
            BatchOp::InternerDump(op) => {
                assert_eq!(op.since, Some(0));
                assert_eq!(
                    op.incarnation,
                    Some(INC),
                    "request fences on the seeded Inc"
                );
            }
            other => panic!("expected InternerDump, got {other:?}"),
        }
        let mut result = QueryResult::default();
        result
            .records
            .push(dump_record(WRONG_INC, 1, &[(1, "stolen")]));
        let mut results = new_map();
        results.insert(alias, result);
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
    let result = client.refresh_repo("ic", "main").await;
    assert!(
        matches!(
            &result,
            Err(crate::error::ClientError::Protocol(message))
                if message.contains("does not match the requested fence")
        ),
        "{result:?}"
    );
    assert!(client.resolve_field("ic", "main", "stolen").is_none());
    let fm = client.interner_cache().get_or_create("ic", "main");
    assert_eq!(fm.id_of("stolen"), None, "nothing merged on Inc mismatch");
    assert_eq!(
        fm.complete_epoch(),
        0,
        "watermark not advanced on Inc mismatch"
    );
    assert_eq!(
        client.dictionary_cache().incarnation_of("ic", "main"),
        Some(INC),
        "cached mirror keeps the seeded incarnation"
    );
    let (_, mirror) = client
        .dictionary_cache()
        .repo_dictionary("ic", "main")
        .expect("seeded entry survives");
    assert_eq!(mirror.id_of("stolen"), None);
    drop(client);
    drop(_client_read);
    drop(_server_write);
    server.await.unwrap();
}

/// §B.4: a touch reply whose Inc does not match the request fence is a
/// typed protocol error and caches nothing.
#[tokio::test]
async fn touch_with_wrong_reply_incarnation_is_typed_protocol_error() {
    let (c2s_client, mut c2s_server) = duplex(64 * 1024);
    let (mut s2c_server, c2s_client_reader) = duplex(64 * 1024);
    let (client_reader, _server_write) = split(c2s_client_reader);
    let (_client_read, client_writer) = split(c2s_client);
    let client = Client::for_test(client_reader, client_writer, LifecycleHooks::default());
    seed_inc(&client, "ic", "main");
    const WRONG_INC: [u8; 16] = [9; 16];
    let server = tokio::spawn(async move {
        let frame = read_frame(&mut c2s_server, MAX_FRAME_SIZE_DEFAULT)
            .await
            .unwrap();
        let env = TestRequestFrame::from_msgpack(&frame).unwrap();
        let req: DbRequest = wire_decode(&env.req).unwrap();
        let DbRequest::Execute { batch, .. } = req else {
            panic!("expected Execute")
        };
        let alias = *batch.queries.keys().next().unwrap();
        match &batch.queries.values().next().unwrap().op {
            BatchOp::InternerTouch(op) => {
                assert_eq!(op.incarnation, INC, "request fences on the seeded Inc");
                assert_eq!(op.names, vec!["wanted".to_owned()]);
            }
            other => panic!("expected InternerTouch, got {other:?}"),
        }
        let mut result = QueryResult::default();
        result.records.push(touch_record(WRONG_INC, 9, &[9]));
        let mut results = new_map();
        results.insert(alias, result);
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
    client
        .interner_cache()
        .get_or_create("ic", "main")
        .insert_sparse_entry("other", 3);
    let result = client.touch_fields("ic", "main", &["wanted"]).await;
    assert!(
        matches!(
            &result,
            Err(crate::error::ClientError::Protocol(message))
                if message.contains("does not match the request fence")
        ),
        "{result:?}"
    );
    assert_eq!(client.resolve_field("ic", "main", "other"), Some(3));
    assert!(client.resolve_field("ic", "main", "wanted").is_none());
    let (_, mirror) = client
        .dictionary_cache()
        .repo_dictionary("ic", "main")
        .expect("seeded entry survives");
    assert_eq!(mirror.id_of("wanted"), None, "stale-Inc touch not mirrored");
    assert_eq!(mirror.name_of(9), None);
    drop(client);
    drop(_client_read);
    drop(_server_write);
    server.await.unwrap();
}
