//! Host-ABI tests for the numeric `db_execute` and dictionary imports:
//! raw guest WAT modules and typed procedures pin the gateway wire contract.

use crate::gateway::db_gateway::{DbGateway, DbGatewayError};
use crate::gateway::MockDictionaryGateway;
use crate::wasm::test_linker_and_store_with_db;
use crate::{
    AdmissionPolicy, FnBatch, FnCtx, FunctionError, Params, ShamirFunction, TierMode, WasmEngine,
    WasmFunction, WasmLimits,
};
use shamir_lang::{compile, CompileOptions, Stage};
use shamir_query_builder::batch::Batch;
use shamir_query_builder::shamir_query_types::batch::{BatchRequest, BatchResponse};
use shamir_query_builder::shamir_query_types::read::{
    FieldId, OpSlot, QueryRecord, QueryResult, ReadQuery,
};
use shamir_query_builder::shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_builder::shamir_query_types::write::DVal;
use shamir_query_builder::write::dict::DictionarySnapshot;
use shamir_types::types::common::{new_map, TMap};
use shamir_types::types::value::QueryValue;
use std::sync::{Arc, Mutex};

// ── WAT fixtures ─────────────────────────────────────────────────────

/// Escape raw bytes as a WAT `data` segment string.
fn wat_escape(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 4);
    for &b in bytes {
        match b {
            b'\\' => out.push_str("\\\\"),
            b'"' => out.push_str("\\\""),
            0x20..=0x7e => out.push(b as char),
            _ => out.push_str(&format!("\\{b:02x}")),
        }
    }
    out
}

/// Minimal guest with a bump allocator and request bytes at offset 0.
fn execute_guest_wat(request: &[u8]) -> String {
    format!(
        r#"(module
  (import "shamir_host" "db_execute" (func $exec (param i32 i32) (result i64)))
  (memory (export "memory") 2)
  (data (i32.const 0) "{data}")
  (global $bump (mut i32) (i32.const 4096))
  (func (export "shamir_alloc") (param $len i32) (result i32)
    (local $ptr i32)
    (local.set $ptr (global.get $bump))
    (global.set $bump (i32.add (global.get $bump) (local.get $len)))
    (local.get $ptr))
  (func (export "run") (result i64)
    (call $exec (i32.const 0) (i32.const {len}))))"#,
        data = wat_escape(request),
        len = request.len(),
    )
}

/// Guest requesting a field touch with the names blob at offset 0.
fn touch_guest_wat(names_blob: &[u8]) -> String {
    format!(
        r#"(module
  (import "shamir_host" "db_touch_fields" (func $touch (param i32 i32 i32 i32) (result i64)))
  (memory (export "memory") 2)
  (data (i32.const 0) "{data}")
  (func (export "run") (result i64)
    (call $touch (i32.const 0) (i32.const {len}) (i32.const 4096) (i32.const 1024))))"#,
        data = wat_escape(names_blob),
        len = names_blob.len(),
    )
}

/// Guest requesting a dictionary refresh since `since` into the out window.
fn refresh_guest_wat(since: i64) -> String {
    format!(
        r#"(module
  (import "shamir_host" "db_refresh" (func $refresh (param i64 i32 i32) (result i64)))
  (memory (export "memory") 2)
  (func (export "run") (result i64)
    (call $refresh (i64.const {since}) (i32.const 4096) (i32.const 1024))))"#
    )
}

// ── Guest execution helpers ──────────────────────────────────────────

async fn run_execute_guest(db: Arc<dyn DbGateway>, wat: &str) -> Result<Vec<u8>, wasmtime::Error> {
    let engine = Arc::new(WasmEngine::new().expect("engine"));
    let (linker, mut store) =
        test_linker_and_store_with_db(&engine, db, "main").expect("linker and store");
    store.set_fuel(10_000_000).expect("fuel");
    store.set_epoch_deadline(u64::MAX);
    let module =
        wasmtime::Module::new(engine.engine(), wat::parse_str(wat).expect("wat")).expect("module");
    let instance = linker
        .instantiate_async(&mut store, &module)
        .await
        .expect("instantiate");
    let run = instance
        .get_typed_func::<(), i64>(&mut store, "run")
        .expect("run");
    let packed = run.call_async(&mut store, ()).await?;
    let ptr = (packed >> 32) as u32 as usize;
    let len = (packed as u64 & 0xffff_ffff) as usize;
    let memory = instance.get_memory(&mut store, "memory").expect("memory");
    Ok(memory.data(&store)[ptr..ptr + len].to_vec())
}

async fn run_out_guest(
    db: Arc<dyn DbGateway>,
    wat: &str,
    out_ptr: usize,
    cap: usize,
) -> Result<(i64, Vec<u8>), wasmtime::Error> {
    let engine = Arc::new(WasmEngine::new().expect("engine"));
    let (linker, mut store) =
        test_linker_and_store_with_db(&engine, db, "main").expect("linker and store");
    store.set_fuel(10_000_000).expect("fuel");
    store.set_epoch_deadline(u64::MAX);
    let module =
        wasmtime::Module::new(engine.engine(), wat::parse_str(wat).expect("wat")).expect("module");
    let instance = linker
        .instantiate_async(&mut store, &module)
        .await
        .expect("instantiate");
    let run = instance
        .get_typed_func::<(), i64>(&mut store, "run")
        .expect("run");
    let total = run.call_async(&mut store, ()).await?;
    let n = (total.max(0) as usize).min(cap);
    let memory = instance.get_memory(&mut store, "memory").expect("memory");
    let bytes = memory.data(&store)[out_ptr..out_ptr + n].to_vec();
    Ok((total, bytes))
}

// ── Gateway fixtures ─────────────────────────────────────────────────

struct ExecuteEchoDb {
    request: Mutex<Option<Vec<u8>>>,
    response: Vec<u8>,
}

#[async_trait::async_trait]
impl DbGateway for ExecuteEchoDb {
    async fn get(
        &self,
        _: &str,
        _: &str,
        _: QueryValue,
    ) -> Result<Option<QueryValue>, DbGatewayError> {
        Err(DbGatewayError::Execution("unused".into()))
    }

    async fn insert(&self, _: &str, _: &str, _: QueryValue) -> Result<QueryValue, DbGatewayError> {
        Err(DbGatewayError::Execution("unused".into()))
    }

    async fn query(
        &self,
        _: &str,
        _: &str,
        _: Option<QueryValue>,
    ) -> Result<Vec<QueryValue>, DbGatewayError> {
        Err(DbGatewayError::Execution("unused".into()))
    }

    async fn execute(&self, request: &[u8]) -> Result<Vec<u8>, DbGatewayError> {
        let mut slot = self.request.lock().expect("request lock");
        *slot = Some(request.to_vec());
        Ok(self.response.clone())
    }

    async fn dictionary(&self, _: &str) -> Result<Vec<u8>, DbGatewayError> {
        Err(DbGatewayError::Execution(
            "unexpected dictionary call".into(),
        ))
    }

    async fn touch_fields(&self, _: &str, _: &[u8]) -> Result<Vec<u8>, DbGatewayError> {
        Err(DbGatewayError::Execution(
            "unexpected dictionary call".into(),
        ))
    }

    async fn refresh(&self, _: &str, _: u64) -> Result<Vec<u8>, DbGatewayError> {
        Err(DbGatewayError::Execution(
            "unexpected dictionary call".into(),
        ))
    }
}

struct FixtureDictionaryDb {
    dictionary: Vec<u8>,
    touch_reply: Vec<u8>,
    refresh_reply: Vec<u8>,
    execute_reply: Vec<u8>,
    executed: Mutex<Vec<Vec<u8>>>,
}

#[async_trait::async_trait]
impl DbGateway for FixtureDictionaryDb {
    async fn get(
        &self,
        _: &str,
        _: &str,
        _: QueryValue,
    ) -> Result<Option<QueryValue>, DbGatewayError> {
        Err(DbGatewayError::Execution("unused".into()))
    }

    async fn insert(&self, _: &str, _: &str, _: QueryValue) -> Result<QueryValue, DbGatewayError> {
        Err(DbGatewayError::Execution("unused".into()))
    }

    async fn query(
        &self,
        _: &str,
        _: &str,
        _: Option<QueryValue>,
    ) -> Result<Vec<QueryValue>, DbGatewayError> {
        Err(DbGatewayError::Execution("unused".into()))
    }

    async fn execute(&self, request: &[u8]) -> Result<Vec<u8>, DbGatewayError> {
        self.executed
            .lock()
            .expect("executed lock")
            .push(request.to_vec());
        Ok(self.execute_reply.clone())
    }

    async fn dictionary(&self, _: &str) -> Result<Vec<u8>, DbGatewayError> {
        Ok(self.dictionary.clone())
    }

    async fn touch_fields(&self, _: &str, _: &[u8]) -> Result<Vec<u8>, DbGatewayError> {
        Ok(self.touch_reply.clone())
    }

    async fn refresh(&self, _: &str, _: u64) -> Result<Vec<u8>, DbGatewayError> {
        Ok(self.refresh_reply.clone())
    }
}

fn snapshot_payload(inc: [u8; 16], watermark: u64, pairs: &[(u64, &str)]) -> Vec<u8> {
    DictionarySnapshot {
        repo: "main".into(),
        inc,
        watermark,
        pairs: pairs
            .iter()
            .map(|(id, name)| (*id, (*name).to_string()))
            .collect(),
    }
    .encode()
    .expect("snapshot encodes")
}

fn compute_error_message(error: &FunctionError) -> &str {
    match error {
        FunctionError::Compute(message) => message.as_str(),
        other => panic!("expected FunctionError::Compute, got {other}"),
    }
}

async fn compiled(source: &str) -> WasmFunction {
    let module = compile(
        source,
        &CompileOptions {
            stage: Stage::Procedures,
            ..CompileOptions::default()
        },
    )
    .expect("procedure source compiles");
    let engine = Arc::new(WasmEngine::new().expect("engine"));
    let (function, _report) = WasmFunction::from_binary_admitted_blocking(
        engine,
        &module.wasm,
        WasmLimits::default(),
        TierMode::Auto,
        AdmissionPolicy::Load,
    )
    .await
    .expect("procedure module admitted and loaded");
    function
}

async fn call_procedure(
    db: Arc<dyn DbGateway>,
    function: &WasmFunction,
) -> Result<QueryValue, FunctionError> {
    let ctx = FnCtx::new().with_db(db, "main".to_string());
    function
        .call(&ctx, &FnBatch::new(), &Params::from_map(TMap::default()))
        .await
}

/// Valid numeric reply whose slot-0 row names unknown field id 99, forcing
/// the reply raiser's single dictionary refresh.
fn unknown_field_reply() -> Vec<u8> {
    let mut row: TMap<FieldId, DVal> = new_map();
    row.insert(
        FieldId::new(99).expect("unknown field id is nonzero"),
        DVal::Int(1),
    );
    let mut results = new_map();
    results.insert(
        OpSlot(0),
        QueryResult::default().with_records(vec![QueryRecord::Full(DVal::Map(row), None)]),
    );
    let bytes = wire_encode(
        &BatchResponse::default()
            .with_id(0)
            .with_results(results)
            .with_execution_plan(Vec::new())
            .with_execution_time_us(0)
            .with_edge_provenance(Default::default())
            .with_transaction(None)
            .with_interner_delta(Default::default()),
    )
    .expect("reply encodes as numeric wire bytes");
    wire_decode::<BatchResponse>(&bytes).expect("reply decodes strictly");
    bytes
}

const RESOLVED_ROWS_READ: &str = r#"@entry procedure p() -> i64 {
    let b = batch_read(batch(), "u", "people", null);
    let resp = db_execute(request(b));
    let rows: [{ late: i64 }]? = response_rows(resp, "u");
    if (is_null(rows)) { return 0; }
    return 1;
}"#;

const RESOLVED_FILTER_READ: &str = r#"@entry procedure p() -> i64 {
    let b = batch_read(batch(), "u", "people", { name: "Zed" });
    let resp = db_execute(request(b));
    return 0;
}"#;

// ── Numeric wire tests ───────────────────────────────────────────────

#[tokio::test]
async fn numeric_db_execute_round_trips_through_host_and_gateway() {
    let mut batch = Batch::new();
    batch.id(7);
    batch.query("rows", ReadQuery::new("items"));
    let request = batch.to_msgpack().expect("numeric request");
    wire_decode::<BatchRequest>(&request).expect("numeric request decodes strictly");
    let response = wire_encode(
        &BatchResponse::default()
            .with_id(7)
            .with_results(new_map())
            .with_execution_plan(Vec::new())
            .with_execution_time_us(5)
            .with_edge_provenance(Default::default())
            .with_transaction(None)
            .with_interner_delta(Default::default()),
    )
    .expect("numeric response encodes");
    wire_decode::<BatchResponse>(&response).expect("numeric response decodes strictly");
    let db = Arc::new(ExecuteEchoDb {
        request: Mutex::new(None),
        response: response.clone(),
    });
    let received = run_execute_guest(db.clone(), &execute_guest_wat(&request))
        .await
        .expect("numeric db_execute round-trips");
    assert_eq!(received, response, "guest receives gateway reply bytes");
    let recorded = db.request.lock().expect("request lock").clone();
    assert_eq!(
        recorded.as_deref(),
        Some(request.as_slice()),
        "gateway receives numeric request bytes"
    );
}

#[tokio::test]
async fn malformed_numeric_db_execute_reply_is_a_typed_gateway_refusal() {
    let mut batch = Batch::new();
    batch.id(7);
    batch.query("rows", ReadQuery::new("items"));
    let request = batch.to_msgpack().expect("numeric request");
    let db = Arc::new(ExecuteEchoDb {
        request: Mutex::new(None),
        response: vec![0x81, 0xa1],
    });
    let error = run_execute_guest(db, &execute_guest_wat(&request))
        .await
        .expect_err("malformed reply must be refused");
    let Some(FunctionError::DbRefused { message, .. }) = error.downcast_ref::<FunctionError>()
    else {
        panic!("expected typed FunctionError::DbRefused, got {error:#}");
    };
    assert!(
        message.contains("execute: response decode error"),
        "expected response decode refusal, got {message}"
    );
}

// ── Dictionary import round-trips ────────────────────────────────────

#[tokio::test]
async fn numeric_db_touch_fields_round_trips_gateway_snapshot() {
    let mock = Arc::new(MockDictionaryGateway::new("main").with_pairs(vec![(1, "id".to_string())]));
    let db: Arc<dyn DbGateway> = mock.clone();
    let blob = crate::gateway::names_blob(&["name", "name", "role"]);
    let (total, bytes) = run_out_guest(db, &touch_guest_wat(&blob), 4096, 1024)
        .await
        .expect("touch round-trips");
    assert!(total >= 0, "touch reply total is nonnegative: {total}");
    assert!(
        (total as usize) <= 1024,
        "touch reply fits capacity: {total}"
    );
    assert_eq!(bytes.len(), total as usize, "out window holds full reply");
    let snapshot = DictionarySnapshot::decode("main", &bytes).expect("gateway-shaped touch reply");
    assert_eq!(
        snapshot.inc, mock.inc,
        "snapshot keeps the gateway incarnation"
    );
    assert_eq!(snapshot.watermark, 3, "touch advances the mint watermark");
    assert_eq!(
        snapshot.pairs,
        vec![(2, "name".to_string()), (3, "role".to_string())],
        "touch pairs are request-order and deduped"
    );
}

#[tokio::test]
async fn numeric_db_refresh_round_trips_gateway_snapshot() {
    let mock = Arc::new(MockDictionaryGateway::new("main").with_pairs(vec![
        (1, "id".to_string()),
        (2, "name".to_string()),
        (5, "late".to_string()),
    ]));
    let db: Arc<dyn DbGateway> = mock.clone();
    let (total, bytes) = run_out_guest(db, &refresh_guest_wat(2), 4096, 1024)
        .await
        .expect("refresh round-trips");
    assert!(total >= 0, "refresh reply total is nonnegative: {total}");
    assert!(
        (total as usize) <= 1024,
        "refresh reply fits capacity: {total}"
    );
    assert_eq!(bytes.len(), total as usize, "out window holds full reply");
    let snapshot =
        DictionarySnapshot::decode("main", &bytes).expect("gateway-shaped refresh reply");
    assert_eq!(
        snapshot.inc, mock.inc,
        "snapshot keeps the gateway incarnation"
    );
    assert_eq!(
        snapshot.watermark, 5,
        "refresh carries the gateway watermark"
    );
    assert_eq!(
        snapshot.pairs,
        vec![(5, "late".to_string())],
        "refresh returns only entries above since"
    );
}

// ── Guest dictionary refresh and touch refusals ──────────────────────

#[tokio::test]
async fn guest_dictionary_refuses_an_incarnation_mismatch_on_refresh() {
    let function = compiled(RESOLVED_ROWS_READ).await;
    let db = Arc::new(FixtureDictionaryDb {
        dictionary: snapshot_payload([0u8; 16], 1, &[(1, "id")]),
        touch_reply: Vec::new(),
        refresh_reply: snapshot_payload([1u8; 16], 2, &[(99, "late")]),
        execute_reply: unknown_field_reply(),
        executed: Mutex::new(Vec::new()),
    });
    let error = call_procedure(db.clone(), &function)
        .await
        .expect_err("incarnation mismatch on refresh must refuse");
    let message = compute_error_message(&error);
    assert!(
        message.contains("guest invalid argument: field resolution failed"),
        "expected the shared guest dictionary refusal, got {message}"
    );
    assert_eq!(
        db.executed.lock().expect("executed lock").len(),
        1,
        "the execute reply was decoded before the guest refresh refusal"
    );
}

#[tokio::test]
async fn guest_dictionary_refuses_a_regressed_watermark_on_refresh() {
    let function = compiled(RESOLVED_ROWS_READ).await;
    let db = Arc::new(FixtureDictionaryDb {
        dictionary: snapshot_payload([0u8; 16], 1, &[(1, "id")]),
        touch_reply: Vec::new(),
        refresh_reply: snapshot_payload([0u8; 16], 0, &[(2, "x")]),
        execute_reply: unknown_field_reply(),
        executed: Mutex::new(Vec::new()),
    });
    let error = call_procedure(db.clone(), &function)
        .await
        .expect_err("regressed watermark on refresh must refuse");
    let message = compute_error_message(&error);
    assert!(
        message.contains("guest invalid argument: field resolution failed"),
        "expected the shared guest dictionary refusal, got {message}"
    );
    assert_eq!(
        db.executed.lock().expect("executed lock").len(),
        1,
        "the execute reply was decoded before the guest refresh refusal"
    );
}

#[tokio::test]
async fn guest_dictionary_refuses_a_zero_id_on_refresh() {
    let function = compiled(RESOLVED_ROWS_READ).await;
    let db = Arc::new(FixtureDictionaryDb {
        dictionary: snapshot_payload([0u8; 16], 1, &[(1, "id")]),
        touch_reply: Vec::new(),
        refresh_reply: snapshot_payload([0u8; 16], 2, &[(0, "bad")]),
        execute_reply: unknown_field_reply(),
        executed: Mutex::new(Vec::new()),
    });
    let error = call_procedure(db.clone(), &function)
        .await
        .expect_err("zero id on refresh must refuse");
    let message = compute_error_message(&error);
    assert!(
        message.contains("guest invalid argument: field resolution failed"),
        "expected the shared guest dictionary refusal, got {message}"
    );
    assert_eq!(
        db.executed.lock().expect("executed lock").len(),
        1,
        "the execute reply was decoded before the guest refresh refusal"
    );
}

#[tokio::test]
async fn guest_dictionary_touch_refuses_incarnation_watermark_and_zero_id() {
    let function = compiled(RESOLVED_FILTER_READ).await;
    let dictionary = snapshot_payload([0u8; 16], 1, &[(1, "id")]);
    let cases = [
        (
            "incarnation mismatch",
            snapshot_payload([1u8; 16], 2, &[(2, "name")]),
        ),
        (
            "watermark regression",
            snapshot_payload([0u8; 16], 0, &[(2, "name")]),
        ),
        (
            "zero field id",
            snapshot_payload([0u8; 16], 2, &[(0, "name")]),
        ),
    ];
    for (case, touch_reply) in cases {
        let db = Arc::new(FixtureDictionaryDb {
            dictionary: dictionary.clone(),
            touch_reply,
            refresh_reply: Vec::new(),
            execute_reply: Vec::new(),
            executed: Mutex::new(Vec::new()),
        });
        let error = call_procedure(db.clone(), &function).await.expect_err(case);
        let message = compute_error_message(&error);
        assert!(
            message.contains("guest invalid argument: field resolution failed"),
            "case {case}: expected the shared guest dictionary refusal, got {message}"
        );
        assert!(
            db.executed.lock().expect("executed lock").is_empty(),
            "case {case}: refused touch must not reach gateway.execute"
        );
    }
}

#[tokio::test]
async fn guest_dictionary_refresh_resolves_unknown_row_field_for_projection() {
    let function = compiled(RESOLVED_ROWS_READ).await;
    let db = Arc::new(FixtureDictionaryDb {
        dictionary: snapshot_payload([0u8; 16], 1, &[(1, "id")]),
        touch_reply: Vec::new(),
        refresh_reply: snapshot_payload([0u8; 16], 2, &[(99, "late")]),
        execute_reply: unknown_field_reply(),
        executed: Mutex::new(Vec::new()),
    });
    let value = call_procedure(db.clone(), &function)
        .await
        .expect("guest dictionary refresh resolves the unknown row field");
    assert_eq!(
        value,
        QueryValue::Int(1),
        "projected rows resolve `late` from the refreshed dictionary"
    );
    assert_eq!(
        db.executed.lock().expect("executed lock").len(),
        1,
        "one execute request reached the gateway"
    );
}

#[tokio::test]
async fn named_request_bytes_are_refused_before_the_gateway() {
    let raw = vec![0x81, 0xa2, b'i', b'd', 0x00];
    let db = Arc::new(ExecuteEchoDb {
        request: Mutex::new(None),
        response: Vec::new(),
    });
    let error = run_execute_guest(db.clone(), &execute_guest_wat(&raw))
        .await
        .expect_err("named request bytes must be refused");
    let Some(FunctionError::DbRefused { message, .. }) = error.downcast_ref::<FunctionError>()
    else {
        panic!("expected typed FunctionError::DbRefused, got {error:#}");
    };
    assert!(
        message.contains("execute: request decode error"),
        "expected request decode refusal, got {message}"
    );
    assert!(
        db.request.lock().expect("request lock").is_none(),
        "refused request must not reach gateway.execute"
    );
}
