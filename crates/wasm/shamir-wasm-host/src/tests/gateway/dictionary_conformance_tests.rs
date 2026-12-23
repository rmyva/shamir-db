//! Host conformance tests for the `db_touch_fields` `DictionarySnapshot`
//! contract and the host dictionary fault conversion.

use crate::gateway::db_gateway::{DbGateway, DbGatewayError};
use crate::gateway::{names_blob, MockDictionaryGateway};
use crate::wasm::test_linker_and_store_with_db;
use crate::{
    AdmissionPolicy, FnBatch, FnCtx, FunctionError, Params, ShamirFunction, TierMode, WasmEngine,
    WasmFunction, WasmLimits,
};
use shamir_lang::{compile, CompileOptions, Stage};
use shamir_query_builder::shamir_query_types::wire::codec::wire_decode;
use shamir_query_builder::shamir_query_types::wire::{WireFault, WireFaultCode};
use shamir_query_builder::write::dict::DictionarySnapshot;
use shamir_types::types::common::TMap;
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

// ── Guest execution helper ───────────────────────────────────────────

async fn run_out_guest(
    db: Arc<dyn DbGateway>,
    wat: &str,
    out_ptr: usize,
    cap: usize,
) -> (i64, Vec<u8>) {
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
    let total = run.call_async(&mut store, ()).await.expect("guest run");
    let n = (total.max(0) as usize).min(cap);
    let memory = instance.get_memory(&mut store, "memory").expect("memory");
    let bytes = memory.data(&store)[out_ptr..out_ptr + n].to_vec();
    (total, bytes)
}

// ── Gateway fixture ──────────────────────────────────────────────────

#[derive(Clone, Copy)]
enum TouchFault {
    AccessDenied,
    QuotaExceeded,
    PersistenceFailed,
}

enum TouchConfig {
    Reply(Vec<u8>),
    Fault(TouchFault),
}

struct ConformanceDb {
    dictionary: Vec<u8>,
    touch: TouchConfig,
    executed: Mutex<Vec<Vec<u8>>>,
}

impl ConformanceDb {
    fn new(touch: TouchConfig) -> Self {
        Self {
            dictionary: snapshot_payload([0u8; 16], 1, &[(1, "id")]),
            touch,
            executed: Mutex::new(Vec::new()),
        }
    }

    fn executed(&self) -> Vec<Vec<u8>> {
        self.executed.lock().expect("executed lock").clone()
    }
}

#[async_trait::async_trait]
impl DbGateway for ConformanceDb {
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
        Err(DbGatewayError::Execution("unexpected execute".into()))
    }

    async fn dictionary(&self, _: &str) -> Result<Vec<u8>, DbGatewayError> {
        Ok(self.dictionary.clone())
    }

    async fn touch_fields(&self, _: &str, _: &[u8]) -> Result<Vec<u8>, DbGatewayError> {
        match &self.touch {
            TouchConfig::Reply(bytes) => Ok(bytes.clone()),
            TouchConfig::Fault(fault) => Err(match fault {
                TouchFault::AccessDenied => DbGatewayError::Permission {
                    message: "db_touch_fields: read-only principal".into(),
                    code: Some("access_denied".into()),
                    source: Box::new(std::io::Error::new(
                        std::io::ErrorKind::PermissionDenied,
                        "read-only principal",
                    )),
                },
                TouchFault::QuotaExceeded => DbGatewayError::ExecutionSource {
                    message: "field registration quota exceeded".into(),
                    code: Some("interner_quota_exceeded".into()),
                    source: Box::new(std::io::Error::other("field registration quota exceeded")),
                },
                TouchFault::PersistenceFailed => {
                    DbGatewayError::Execution("db_touch_fields: persistence failed".into())
                }
            }),
        }
    }

    async fn refresh(&self, _: &str, _: u64) -> Result<Vec<u8>, DbGatewayError> {
        Err(DbGatewayError::Execution("unexpected refresh".into()))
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
) -> Result<(), FunctionError> {
    let ctx = FnCtx::new().with_db(db, "main".to_string());
    function
        .call(&ctx, &FnBatch::new(), &Params::from_map(TMap::default()))
        .await
        .map(|_| ())
}

const RESOLVED_FILTER_READ: &str = r#"@entry procedure p() -> i64 {
    let b = batch_read(batch(), "u", "people", { name: "Zed" });
    let resp = db_execute(request(b));
    return 0;
}"#;

const TWO_FIELD_FILTER_READ: &str = r#"@entry procedure p() -> i64 {
    let b = batch_read(batch(), "u", "people", { name: "Zed", role: "admin" });
    let resp = db_execute(request(b));
    return 0;
}"#;

// ── Conformance tests ────────────────────────────────────────────────

#[tokio::test]
async fn touch_fault_replies_preserve_access_denied_quota_and_internal() {
    let blob = names_blob(&["x"]);
    let wat = touch_guest_wat(&blob);
    let cases = [
        (TouchFault::AccessDenied, WireFaultCode::AccessDenied),
        (
            TouchFault::QuotaExceeded,
            WireFaultCode::InternerQuotaExceeded,
        ),
        (TouchFault::PersistenceFailed, WireFaultCode::Internal),
    ];
    for (fault, expected) in cases {
        let db: Arc<dyn DbGateway> = Arc::new(ConformanceDb::new(TouchConfig::Fault(fault)));
        let (total, bytes) = run_out_guest(db, &wat, 4096, 1024).await;
        assert!(total > 0, "fault reply total is positive: {total}");
        assert_eq!(bytes.len(), total as usize, "out window holds full reply");
        assert!(
            DictionarySnapshot::decode("main", &bytes).is_err(),
            "a fault reply is never snapshot-shaped"
        );
        let decoded = wire_decode::<WireFault>(&bytes).expect("fault reply decodes as a WireFault");
        assert_eq!(
            decoded.code, expected,
            "fault reply preserves the expected WireFault code"
        );
    }
}

#[tokio::test]
async fn numeric_db_touch_fields_returns_existing_and_minted_pairs_in_first_seen_order() {
    let mock = Arc::new(MockDictionaryGateway::new("main").with_pairs(vec![(1, "id".to_string())]));
    let db: Arc<dyn DbGateway> = mock.clone();
    let blob = names_blob(&["id", "name", "id", "role"]);
    let (total, bytes) = run_out_guest(db, &touch_guest_wat(&blob), 4096, 1024).await;
    assert!(total > 0, "touch reply total is positive: {total}");
    assert_eq!(bytes.len(), total as usize, "out window holds full reply");
    let snapshot = DictionarySnapshot::decode("main", &bytes).expect("gateway-shaped touch reply");
    assert_eq!(
        snapshot.inc, mock.inc,
        "snapshot keeps the gateway incarnation"
    );
    assert_eq!(snapshot.watermark, 3, "touch advances the mint watermark");
    assert_eq!(
        snapshot.pairs,
        vec![
            (1, "id".to_string()),
            (2, "name".to_string()),
            (3, "role".to_string()),
        ],
        "touch returns existing and minted pairs in first-seen order"
    );
}

#[tokio::test]
async fn guest_dictionary_rejects_legacy_ids_array_touch_reply_without_execute() {
    let function = compiled(RESOLVED_FILTER_READ).await;
    let legacy = rmp_serde::to_vec(&[2u64]).expect("encode bare ids array");
    let db = Arc::new(ConformanceDb::new(TouchConfig::Reply(legacy)));
    let gateway: Arc<dyn DbGateway> = db.clone();
    let error = call_procedure(gateway, &function)
        .await
        .expect_err("legacy bare ids array touch reply must refuse");
    let message = compute_error_message(&error);
    assert!(
        message.contains("guest invalid argument: field resolution failed"),
        "expected the shared guest dictionary refusal, got {message}"
    );
    assert!(
        db.executed().is_empty(),
        "refused touch must not reach gateway.execute"
    );
}

#[tokio::test]
async fn guest_dictionary_refuses_malformed_touch_replies_without_execute() {
    let function = compiled(TWO_FIELD_FILTER_READ).await;
    let cases: [(&str, Vec<u8>); 4] = [
        (
            "wrong order",
            snapshot_payload([0u8; 16], 3, &[(2, "role"), (3, "name")]),
        ),
        (
            "missing pair",
            snapshot_payload([0u8; 16], 2, &[(2, "name")]),
        ),
        (
            "duplicate id pair",
            snapshot_payload([0u8; 16], 2, &[(2, "name"), (2, "role")]),
        ),
        (
            "conflicting pair with held id",
            snapshot_payload([0u8; 16], 3, &[(1, "name"), (3, "role")]),
        ),
    ];
    for (case, touch_reply) in cases {
        let db = Arc::new(ConformanceDb::new(TouchConfig::Reply(touch_reply)));
        let gateway: Arc<dyn DbGateway> = db.clone();
        let error = call_procedure(gateway, &function).await.expect_err(case);
        let message = compute_error_message(&error);
        assert!(
            message.contains("guest invalid argument: field resolution failed"),
            "case {case}: expected the shared guest dictionary refusal, got {message}"
        );
        assert!(
            db.executed().is_empty(),
            "case {case}: refused touch must not reach gateway.execute"
        );
    }
}

#[tokio::test]
async fn guest_dictionary_failed_touch_and_second_miss_send_no_execute_request() {
    let function = compiled(RESOLVED_FILTER_READ).await;
    let cases: [(&str, TouchConfig); 4] = [
        ("write denial", TouchConfig::Fault(TouchFault::AccessDenied)),
        (
            "structured quota refusal",
            TouchConfig::Fault(TouchFault::QuotaExceeded),
        ),
        (
            "persistence failure",
            TouchConfig::Fault(TouchFault::PersistenceFailed),
        ),
        (
            "unresolved second miss",
            TouchConfig::Reply(snapshot_payload([0u8; 16], 3, &[])),
        ),
    ];
    for (case, touch) in cases {
        let db = Arc::new(ConformanceDb::new(touch));
        let gateway: Arc<dyn DbGateway> = db.clone();
        let error = call_procedure(gateway, &function).await.expect_err(case);
        let message = compute_error_message(&error);
        assert!(
            message.contains("guest invalid argument: field resolution failed"),
            "case {case}: expected the shared guest dictionary refusal, got {message}"
        );
        assert!(
            db.executed().is_empty(),
            "case {case}: failed touch must not reach gateway.execute"
        );
    }
}
