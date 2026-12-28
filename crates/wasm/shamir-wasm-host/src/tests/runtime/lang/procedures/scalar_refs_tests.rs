use crate::gateway::db_gateway::{DbGateway, DbGatewayError};
use crate::{
    AdmissionPolicy, FnBatch, FnCtx, Params, ShamirFunction, TierMode, WasmEngine, WasmFunction,
    WasmLimits,
};
use shamir_lang::{compile, CompileOptions, Stage};
use shamir_query_builder::batch::Batch;
use shamir_query_builder::filter::{and, value_eq, value_gte, value_lte};
use shamir_query_builder::query::Query;
use shamir_query_builder::shamir_query_types::batch::{BatchRequest, BatchResponse};
use shamir_query_builder::shamir_query_types::filter::{Filter, FilterValue};
use shamir_query_builder::shamir_query_types::read::{FieldId, OpSlot, QueryResult};
use shamir_query_builder::shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_builder::val::{func, qref, NavStepInput};
use shamir_query_builder::write::dict::DictionarySnapshot;
use shamir_query_builder::write::{doc, insert, FieldResolver, LocalFieldDictionary};
use shamir_types::types::value::QueryValue;
use std::collections::BTreeSet;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

struct RecordingDb {
    requests: Mutex<Vec<Vec<u8>>>,
    mint: Mutex<MintState>,
}

/// First-touch mint state for `touch_fields` (test fixture: never contended).
struct MintState {
    next_id: u64,
    pairs: Vec<(u64, String)>,
}

fn canned_response() -> Vec<u8> {
    let bytes = wire_encode(
        &BatchResponse::default()
            .with_id(0)
            .with_results(
                [0u64, 1, 2]
                    .into_iter()
                    .map(|slot| (OpSlot(slot), QueryResult::default()))
                    .collect(),
            )
            .with_execution_plan(Vec::new())
            .with_execution_time_us(0)
            .with_edge_provenance(Default::default())
            .with_transaction(None)
            .with_interner_delta(Default::default()),
    )
    .expect("reference response encodes as numeric wire bytes");
    wire_decode::<BatchResponse>(&bytes).expect("reference response decodes strictly");
    bytes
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
        Ok(canned_response())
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

/// Mirrors this file's `test_scope()` id assignments; 8 is the watermark.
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

const READ_TO_READ: &str = r#"@entry procedure p() -> i64 {
    let b0 = batch_read(batch(), "source", "people", null);
    let b1 = batch_read(b0, "second", "people", null);
    const selector: { bool_value: bool, bytes_value: bytes, f64_value: f64, i32_value: i32, i64_value: i64, label: string, string_value: string } = {
        bool_value: query_ref_field(b1, "source", 0, "bool_value"),
        bytes_value: query_ref_field(b1, "second", 0, "bytes_value"),
        f64_value: query_ref_field(b1, "source", 0, "f64_value"),
        i32_value: query_ref_field(b1, "second", 0, "i32_value"),
        i64_value: query_ref_field(b1, "source", 0, "i64_value"),
        label: "literal",
        string_value: query_ref_field(b1, "second", 0, "string_value")
    };
    let b2 = batch_read(b1, "target", "people", selector);
    let response = db_execute(request(b2));
    return 1;
}"#;

const READ_TO_INSERT: &str = r#"@entry procedure p() -> i64 {
    let b0 = batch_read(batch(), "source", "people", null);
    let b1 = batch_read(b0, "second", "people", null);
    const row: { bool_value: bool, bytes_value: bytes, f64_value: f64, i32_value: i32, i64_value: i64, label: string, string_value: string } = {
        bool_value: query_ref_field(b1, "source", 0, "bool_value"),
        bytes_value: query_ref_field(b1, "second", 0, "bytes_value"),
        f64_value: query_ref_field(b1, "source", 0, "f64_value"),
        i32_value: query_ref_field(b1, "second", 0, "i32_value"),
        i64_value: query_ref_field(b1, "source", 0, "i64_value"),
        label: "literal",
        string_value: query_ref_field(b1, "second", 0, "string_value")
    };
    let b2 = batch_insert(b1, "target", "sink", row);
    let response = db_execute(request(b2));
    return 1;
}"#;

fn options() -> CompileOptions {
    CompileOptions {
        stage: Stage::Procedures,
        ..CompileOptions::default()
    }
}

async fn run_reference_source(source: &str) -> Arc<RecordingDb> {
    let module = compile(source, &options()).expect("production reference source compiles");
    let engine = Arc::new(WasmEngine::new().expect("engine constructed"));
    let (function, _report) = WasmFunction::from_binary_admitted_blocking(
        engine,
        &module.wasm,
        WasmLimits::default(),
        TierMode::Auto,
        AdmissionPolicy::Load,
    )
    .await
    .expect("reference module admitted and loaded");
    let db = Arc::new(RecordingDb {
        requests: Mutex::new(Vec::new()),
        mint: Mutex::new(MintState {
            next_id: 9,
            pairs: Vec::new(),
        }),
    });
    let db_gateway: Arc<dyn DbGateway> = db.clone();
    let ctx = FnCtx::new().with_db(db_gateway, "main".to_string());
    assert_eq!(
        function
            .call(&ctx, &FnBatch::new(), &Params::new())
            .await
            .expect("procedure executes"),
        QueryValue::Int(1)
    );
    db
}

fn test_scope() -> LocalFieldDictionary {
    fn entry(name: &str, id: u64) -> (&str, FieldId) {
        (name, FieldId::new(id).expect("valid field id"))
    }
    LocalFieldDictionary::from_pairs([
        entry("bool_value", 1),
        entry("bytes_value", 2),
        entry("f64_value", 3),
        entry("i32_value", 4),
        entry("i64_value", 5),
        entry("label", 6),
        entry("string_value", 7),
        entry("value", 8),
    ])
    .expect("test dictionary builds")
}

fn ref_field(op: u64, scope: &dyn FieldResolver, field: &str) -> FilterValue {
    qref(
        op,
        scope,
        [NavStepInput::Index(0), NavStepInput::Key(field.to_string())],
    )
    .expect("reference resolves in test scope")
}

fn typed_reference_guard(scope: &dyn FieldResolver) -> Filter {
    let type_is = |op: u64, field: &str, kind: &str| {
        value_eq(
            func("value_nav/type_of", [ref_field(op, scope, field)]),
            kind,
        )
    };
    and(vec![
        type_is(0, "bool_value", "bool"),
        type_is(1, "bytes_value", "bytes"),
        type_is(0, "f64_value", "f64"),
        type_is(1, "i32_value", "int"),
        value_gte(ref_field(1, scope, "i32_value"), i64::from(i32::MIN)),
        value_lte(ref_field(1, scope, "i32_value"), i64::from(i32::MAX)),
        type_is(0, "i64_value", "int"),
        type_is(1, "string_value", "string"),
    ])
}

fn read_to_read_batch() -> Batch {
    let scope: Rc<dyn FieldResolver> = Rc::new(test_scope());
    let mut batch = Batch::new();
    batch
        .try_query(
            "source",
            Query::from("people").with_scope(Rc::clone(&scope)),
        )
        .expect("source query builds");
    batch
        .try_query(
            "second",
            Query::from("people").with_scope(Rc::clone(&scope)),
        )
        .expect("second query builds");
    let target = batch
        .try_query(
            "target",
            Query::from("people")
                .with_scope(Rc::clone(&scope))
                .where_eq("bool_value", ref_field(0, &*scope, "bool_value"))
                .where_eq("bytes_value", ref_field(1, &*scope, "bytes_value"))
                .where_eq("f64_value", ref_field(0, &*scope, "f64_value"))
                .where_eq("i32_value", ref_field(1, &*scope, "i32_value"))
                .where_eq("i64_value", ref_field(0, &*scope, "i64_value"))
                .where_eq("label", "literal")
                .where_eq("string_value", ref_field(1, &*scope, "string_value")),
        )
        .expect("target query builds");
    batch.when(&target, typed_reference_guard(&*scope));
    batch
}

fn read_to_insert_batch() -> Batch {
    let scope: Rc<dyn FieldResolver> = Rc::new(test_scope());
    let mut batch = Batch::new();
    batch
        .try_query(
            "source",
            Query::from("people").with_scope(Rc::clone(&scope)),
        )
        .expect("source query builds");
    batch
        .try_query(
            "second",
            Query::from("people").with_scope(Rc::clone(&scope)),
        )
        .expect("second query builds");
    let row = insert("sink").row(
        doc()
            .set("bool_value", ref_field(0, &*scope, "bool_value"))
            .expect("bool reference field")
            .set("bytes_value", ref_field(1, &*scope, "bytes_value"))
            .expect("bytes reference field")
            .set("f64_value", ref_field(0, &*scope, "f64_value"))
            .expect("f64 reference field")
            .set("i32_value", ref_field(1, &*scope, "i32_value"))
            .expect("i32 reference field")
            .set("i64_value", ref_field(0, &*scope, "i64_value"))
            .expect("i64 reference field")
            .set("label", "literal")
            .expect("literal field")
            .set("string_value", ref_field(1, &*scope, "string_value"))
            .expect("string reference field"),
    );
    let target = batch
        .try_insert("target", row, &*scope)
        .expect("target insert builds");
    batch.when(&target, typed_reference_guard(&*scope));
    batch
}

fn assert_request_matches_native(requests: &Mutex<Vec<Vec<u8>>>, native: &Batch) {
    let requests = requests.lock().expect("requests lock");
    assert_eq!(requests.len(), 1);
    let expected = native.build();
    let expected_bytes = native
        .to_msgpack()
        .expect("native batch encodes numeric wire bytes");
    assert_eq!(
        requests[0], expected_bytes,
        "gateway receives exact numeric wire bytes from native typed batch"
    );
    let decoded: BatchRequest =
        wire_decode(&requests[0]).expect("gateway receives numeric BatchRequest");
    assert_eq!(decoded, expected, "gateway receives native typed batch");
}

#[tokio::test]
async fn read_references_match_native_query_and_when_bytes_under_production_compile() {
    let db = run_reference_source(READ_TO_READ).await;
    assert_request_matches_native(&db.requests, &read_to_read_batch());
}

#[tokio::test]
async fn insert_references_match_native_insert_and_when_bytes_under_production_compile() {
    let db = run_reference_source(READ_TO_INSERT).await;
    assert_request_matches_native(&db.requests, &read_to_insert_batch());
}

#[tokio::test]
async fn string_reference_insert_matches_native_single_atom_when_bytes() {
    let source = r#"@entry procedure p() -> i64 {
    let b0 = batch_read(batch(), "source", "people", null);
    const row: { value: string } = { value: query_ref_field(b0, "source", 0, "value") };
    let b1 = batch_insert(b0, "target", "sink", row);
    let response = db_execute(request(b1));
    return 1;
}"#;
    let db = run_reference_source(source).await;

    let scope: Rc<dyn FieldResolver> = Rc::new(test_scope());
    let mut native = Batch::new();
    native
        .try_query(
            "source",
            Query::from("people").with_scope(Rc::clone(&scope)),
        )
        .expect("source query builds");
    let row = insert("sink").row(
        doc()
            .set("value", ref_field(0, &*scope, "value"))
            .expect("reference field builds"),
    );
    let target = native
        .try_insert("target", row, &*scope)
        .expect("target insert builds");
    native.when(
        &target,
        value_eq(
            func("value_nav/type_of", [ref_field(0, &*scope, "value")]),
            "string",
        ),
    );
    assert_request_matches_native(&db.requests, &native);
}

#[tokio::test]
async fn i32_reference_insert_matches_native_three_atom_and_when_bytes() {
    let source = r#"@entry procedure p() -> i64 {
    let b0 = batch_read(batch(), "source", "people", null);
    const row: { value: i32 } = { value: query_ref_field(b0, "source", 0, "value") };
    let b1 = batch_insert(b0, "target", "sink", row);
    let response = db_execute(request(b1));
    return 1;
}"#;
    let db = run_reference_source(source).await;

    let scope: Rc<dyn FieldResolver> = Rc::new(test_scope());
    let mut native = Batch::new();
    native
        .try_query(
            "source",
            Query::from("people").with_scope(Rc::clone(&scope)),
        )
        .expect("source query builds");
    let row = insert("sink").row(
        doc()
            .set("value", ref_field(0, &*scope, "value"))
            .expect("reference field builds"),
    );
    let target = native
        .try_insert("target", row, &*scope)
        .expect("target insert builds");
    native.when(
        &target,
        and(vec![
            value_eq(
                func("value_nav/type_of", [ref_field(0, &*scope, "value")]),
                "int",
            ),
            value_gte(ref_field(0, &*scope, "value"), i64::from(i32::MIN)),
            value_lte(ref_field(0, &*scope, "value"), i64::from(i32::MAX)),
        ]),
    );
    assert_request_matches_native(&db.requests, &native);
}
