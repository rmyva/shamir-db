use crate::gateway::db_gateway::{DbGateway, DbGatewayError};
use crate::{
    AdmissionPolicy, FnBatch, FnCtx, FunctionError, Params, ShamirFunction, TierMode, WasmEngine,
    WasmFunction, WasmLimits,
};
use shamir_lang::{compile, CompileOptions, Stage};
use shamir_query_builder::shamir_query_types::batch::BatchResponse;
use shamir_query_builder::shamir_query_types::read::{OpSlot, QueryResult};
use shamir_query_builder::shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_builder::write::dict::DictionarySnapshot;
use shamir_types::types::common::{new_map, TMap};
use shamir_types::types::value::QueryValue;
use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

const SKIP_MESSAGE: &str = "batch reference did not resolve to the expected scalar";

struct RecordingDb {
    requests: Mutex<Vec<Vec<u8>>>,
    responses: Mutex<Vec<Vec<u8>>>,
    mint: Mutex<MintState>,
}

/// First-touch mint state for `touch_fields` (test fixture: never contended).
struct MintState {
    next_id: u64,
    pairs: Vec<(u64, String)>,
}

#[async_trait::async_trait]
impl DbGateway for RecordingDb {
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
        self.requests
            .lock()
            .expect("requests lock")
            .push(request.to_vec());
        let mut responses = self.responses.lock().expect("responses lock");
        if responses.is_empty() {
            return Err(DbGatewayError::Execution("no canned response".into()));
        }
        Ok(responses.remove(0))
    }
    async fn dictionary(&self, _: &str) -> Result<Vec<u8>, DbGatewayError> {
        Ok(fixture_dictionary_payload())
    }
    async fn touch_fields(&self, _: &str, names: &[u8]) -> Result<Vec<u8>, DbGatewayError> {
        let requested = fixture_names_from_blob(names)?;
        let mut mint = self.mint.lock().expect("dictionary mint lock");
        let mut seen = BTreeSet::new();
        let mut touched = Vec::with_capacity(requested.len());
        for name in requested {
            if !seen.insert(name.clone()) {
                continue;
            }
            let id = match mint.pairs.iter().find(|(_, existing)| *existing == name) {
                Some((id, _)) => *id,
                None => {
                    let id = mint.next_id;
                    mint.next_id += 1;
                    mint.pairs.push((id, name.clone()));
                    id
                }
            };
            touched.push((id, name));
        }
        Ok(fixture_snapshot_payload(&touched, mint.next_id - 1))
    }
    async fn refresh(&self, _: &str, since: u64) -> Result<Vec<u8>, DbGatewayError> {
        let pairs: Vec<(u64, String)> = fixture_pairs()
            .into_iter()
            .filter(|(id, _)| *id > since)
            .collect();
        Ok(fixture_snapshot_payload(&pairs, 8))
    }
}

/// Mirrors `scalar_refs_tests.rs`'s `test_scope()` id assignments; 8 is the
/// watermark.
fn fixture_pairs() -> Vec<(u64, String)> {
    [
        (1, "bool_value"),
        (2, "bytes_value"),
        (3, "f64_value"),
        (4, "i32_value"),
        (5, "i64_value"),
        (6, "label"),
        (7, "string_value"),
        (8, "value"),
    ]
    .into_iter()
    .map(|(id, name)| (id, name.to_string()))
    .collect()
}

fn fixture_snapshot_payload(pairs: &[(u64, String)], watermark: u64) -> Vec<u8> {
    DictionarySnapshot {
        repo: "main".to_owned(),
        inc: [0u8; 16],
        watermark,
        pairs: pairs.to_vec(),
    }
    .encode()
    .expect("fixture dictionary snapshot encodes")
}

fn fixture_dictionary_payload() -> Vec<u8> {
    fixture_snapshot_payload(&fixture_pairs(), 8)
}

fn fixture_names_from_blob(blob: &[u8]) -> Result<Vec<String>, DbGatewayError> {
    let value = QueryValue::from_bytes(blob)
        .map_err(|error| DbGatewayError::Execution(format!("touch names blob: {error}")))?;
    let QueryValue::List(items) = value else {
        return Err(DbGatewayError::Execution(
            "touch names blob is not an array".into(),
        ));
    };
    let mut names = Vec::with_capacity(items.len());
    for item in items {
        let QueryValue::Str(name) = item else {
            return Err(DbGatewayError::Execution(
                "touch names entry is not a string".into(),
            ));
        };
        names.push(name);
    }
    Ok(names)
}

fn response_with_slots(entries: &[(u64, bool)]) -> Vec<u8> {
    let mut results: TMap<OpSlot, QueryResult> = TMap::default();
    for &(slot, skipped) in entries {
        results.insert(OpSlot(slot), QueryResult::default().with_skipped(skipped));
    }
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
    .expect("canned response encodes");
    wire_decode::<BatchResponse>(&bytes).expect("canned response decodes strictly");
    bytes
}

fn standard_response(target_skipped: bool) -> Vec<u8> {
    response_with_slots(&[(0, false), (1, target_skipped)])
}

fn gateway(responses: Vec<Vec<u8>>) -> Arc<RecordingDb> {
    Arc::new(RecordingDb {
        requests: Mutex::new(Vec::new()),
        responses: Mutex::new(responses),
        mint: Mutex::new(MintState {
            next_id: 9,
            pairs: Vec::new(),
        }),
    })
}

async fn compiled(source: &str) -> WasmFunction {
    let options = CompileOptions {
        stage: Stage::Procedures,
        ..CompileOptions::default()
    };
    let module =
        compile(source, &options).expect("procedure source compiles with production compile");
    let engine = Arc::new(WasmEngine::new().expect("engine constructed"));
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

async fn call_with(
    function: &WasmFunction,
    db: Arc<RecordingDb>,
) -> Result<QueryValue, FunctionError> {
    let db_gateway: Arc<dyn DbGateway> = db;
    let ctx = FnCtx::new().with_db(db_gateway, "main".to_string());
    let empty: TMap<String, QueryValue> = TMap::default();
    function
        .call(&ctx, &FnBatch::new(), &Params::from_map(empty))
        .await
}

const DIRECT_REFERENCE: &str = r#"@entry procedure p() -> i64 {
    let b0 = batch_read(batch(), "source", "people", null);
    const value: { id: i64 } = { id: query_ref_field(b0, "source", 0, "id") };
    let b1 = batch_insert(b0, "target", "sink", value);
    let response = db_execute(request(b1));
    return 1;
}"#;

const HELPER_REFERENCE: &str = r#"fn build_plan() -> Batch {
    let b0 = batch_read(batch(), "source", "people", null);
    const value: { id: i64 } = { id: query_ref_field(b0, "source", 0, "id") };
    return batch_insert(b0, "target", "sink", value);
}
fn execute_plan(b: Batch) -> i64 {
    let response = db_execute(request(b));
    return 1;
}
@entry procedure p() -> i64 {
    return execute_plan(build_plan());
}"#;

fn assert_reference_failure(error: &FunctionError) {
    assert!(
        matches!(error, FunctionError::Compute(message)
            if message == &format!("shamir_call: compute error: guest invalid argument: {SKIP_MESSAGE}")),
        "expected exact kind-2 reference failure, got {error}"
    );
}

fn assert_gateway_refusal(error: &FunctionError, marker: &str) {
    match error {
        FunctionError::DbRefused { message, .. } => assert!(
            message.contains(marker),
            "expected refusal message containing {marker:?}, got {message:?}"
        ),
        other => panic!("expected FunctionError::DbRefused, got {other}"),
    }
}

#[tokio::test]
async fn skipped_reference_operation_and_independent_result_fail_with_exact_kind_two() {
    let function = compiled(DIRECT_REFERENCE).await;
    let cases = [
        (
            "guarded target skipped",
            response_with_slots(&[(0, false), (1, true)]),
        ),
        (
            "independent result skipped",
            response_with_slots(&[(0, true), (1, false)]),
        ),
    ];
    for (case, response) in cases {
        let error = call_with(&function, gateway(vec![response]))
            .await
            .expect_err(case);
        assert_reference_failure(&error);
    }
}

#[tokio::test]
async fn skipped_check_refuses_malformed_numeric_responses_at_the_gateway() {
    let function = compiled(DIRECT_REFERENCE).await;
    let mut truncated = response_with_slots(&[(0, false)]);
    truncated.pop();
    let malformed = [
        (
            "empty root map",
            QueryValue::Map(new_map())
                .to_bytes()
                .expect("empty map fixture encodes")
                .to_vec(),
        ),
        (
            "non-map root",
            QueryValue::List(Vec::new())
                .to_bytes()
                .expect("list fixture encodes")
                .to_vec(),
        ),
        ("truncated response", truncated),
    ];
    for (case, response) in malformed {
        let error = call_with(&function, gateway(vec![response]))
            .await
            .expect_err(case);
        assert_gateway_refusal(&error, "execute: response decode error");
    }
}

#[tokio::test]
async fn omitted_and_false_skipped_flags_pass_and_a_fresh_call_succeeds_after_failure() {
    let function = compiled(DIRECT_REFERENCE).await;
    for _ in 0..2 {
        assert_eq!(
            call_with(&function, gateway(vec![standard_response(false)]))
                .await
                .expect("omitted or false skipped flag passes"),
            QueryValue::Int(1)
        );
    }

    let db = gateway(vec![
        response_with_slots(&[(0, false), (1, true)]),
        response_with_slots(&[(0, false), (1, false)]),
    ]);
    let error = call_with(&function, Arc::clone(&db))
        .await
        .expect_err("first execution has a skipped guarded op");
    assert_reference_failure(&error);
    assert_eq!(
        call_with(&function, Arc::clone(&db))
            .await
            .expect("a fresh invocation succeeds after the failure"),
        QueryValue::Int(1)
    );
    assert_eq!(db.requests.lock().expect("requests lock").len(), 2);
}

#[tokio::test]
async fn module_wide_reference_flag_checks_execute_helper_response() {
    let function = compiled(HELPER_REFERENCE).await;
    // Slot 0 is the batch's `source` result; the module-wide guard must
    // catch it even though the guarded op is the insert.
    let error = call_with(&function, gateway(vec![response_with_slots(&[(0, true)])]))
        .await
        .expect_err("execute helper must apply module-wide skipped guard");
    assert_reference_failure(&error);
}

#[test]
fn no_reference_module_keeps_guard_helpers_out_and_import_count_unchanged() {
    let source = r#"@entry procedure p() -> i64 {
    let b = batch_read(batch(), "source", "people", null);
    let response = db_execute(request(b));
    return 1;
}"#;
    let module = compile(
        source,
        &CompileOptions {
            stage: Stage::Procedures,
            ..CompileOptions::default()
        },
    )
    .expect("no-reference procedure compiles");
    assert_eq!(module.report.import_count, 2);
    assert!(
        !module
            .wasm
            .windows(SKIP_MESSAGE.len())
            .any(|window| window == SKIP_MESSAGE.as_bytes()),
        "a module without references must not contain the skipped-check message"
    );
}
