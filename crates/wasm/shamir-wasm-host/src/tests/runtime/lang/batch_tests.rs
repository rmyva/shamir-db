//! Execution tests of the typed builder intrinsics (`batch`, `batch_read`,
//! `batch_insert`, `batch_id`, `request`, `db_execute`, `response_rows`,
//! `response_inserted`) against a recording gateway: the guest encodes the
//! plan as the exact `BatchRequest` DTO, calls the real `db_execute` host
//! import and projects the canned `BatchResponse` through the contextual
//! result type.
use crate::gateway::db_gateway::{DbGateway, DbGatewayError};
use crate::{
    AdmissionPolicy, FnBatch, FnCtx, FunctionError, Params, ShamirFunction, ShamirStage, TierMode,
    WasmEngine, WasmFunction, WasmLimits,
};
use shamir_lang::{compile, CompileOptions};
use shamir_query_builder::batch::Batch;
use shamir_query_builder::dict::{FieldResolver, LocalFieldDictionary};
use shamir_query_builder::filter::{and, eq};
use shamir_query_builder::query::Query;
use shamir_query_builder::shamir_query_types::batch::{BatchRequest, BatchResponse};
use shamir_query_builder::shamir_query_types::read::{
    FieldId, OpSlot, QueryRecord, QueryResult, QueryStats,
};
use shamir_query_builder::shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_query_builder::shamir_query_types::write::DVal;
use shamir_query_builder::write::dict::DictionarySnapshot;
use shamir_query_builder::write::{delete, doc, insert, update};
use shamir_types::types::common::{new_map, TMap};
use shamir_types::types::value::QueryValue;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

/// Records every request and answers with a canned response.
// Test fixture: one short critical section per call, no contention.
struct RecordingDb {
    requests: Mutex<Vec<Vec<u8>>>,
    response: Vec<u8>,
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
        Ok(self.response.clone())
    }
    async fn dictionary(&self, _: &str) -> Result<Vec<u8>, DbGatewayError> {
        Ok(fixture_dictionary_payload())
    }
    async fn touch_fields(&self, _: &str, names: &[u8]) -> Result<Vec<u8>, DbGatewayError> {
        let requested = fixture_names_from_blob(names)?;
        let mut mint = self.mint.lock().expect("dictionary mint lock");
        // Match the gateway: dedupe in first-occurrence request order.
        let mut seen = std::collections::BTreeSet::new();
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
        Ok(fixture_snapshot_payload(&pairs, 9))
    }
}

fn map_of(entries: &[(&str, QueryValue)]) -> QueryValue {
    let mut map = new_map();
    for (key, value) in entries {
        map.insert((*key).to_string(), value.clone());
    }
    QueryValue::Map(map)
}

fn int(value: i64) -> QueryValue {
    QueryValue::Int(value)
}

fn text(value: &str) -> QueryValue {
    QueryValue::Str(value.to_string())
}

/// Dump-backed dictionary lowering every textual field spelling of these
/// fixtures (`id`, `name`, `role`, `owner`, `status`, `profile`, `tags`,
/// `active`, `city`) to repo-published field IDs.
fn fixture_scope() -> Rc<dyn FieldResolver> {
    let dictionary = LocalFieldDictionary::from_pairs([
        ("id", FieldId::new(1).expect("fixture field id is nonzero")),
        (
            "name",
            FieldId::new(2).expect("fixture field id is nonzero"),
        ),
        (
            "role",
            FieldId::new(3).expect("fixture field id is nonzero"),
        ),
        (
            "owner",
            FieldId::new(4).expect("fixture field id is nonzero"),
        ),
        (
            "status",
            FieldId::new(5).expect("fixture field id is nonzero"),
        ),
        (
            "profile",
            FieldId::new(6).expect("fixture field id is nonzero"),
        ),
        (
            "tags",
            FieldId::new(7).expect("fixture field id is nonzero"),
        ),
        (
            "active",
            FieldId::new(8).expect("fixture field id is nonzero"),
        ),
        (
            "city",
            FieldId::new(9).expect("fixture field id is nonzero"),
        ),
    ])
    .expect("fixture dictionary builds");
    Rc::new(dictionary)
}

/// The fixture dictionary pairs served by `RecordingDb::dictionary`, mirroring
/// `fixture_scope`'s id assignments; 9 is the fixture watermark.
fn fixture_pairs() -> Vec<(u64, String)> {
    [
        (1, "id"),
        (2, "name"),
        (3, "role"),
        (4, "owner"),
        (5, "status"),
        (6, "profile"),
        (7, "tags"),
        (8, "active"),
        (9, "city"),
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
    fixture_snapshot_payload(&fixture_pairs(), 9)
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

fn users_query() -> Query {
    Query::from("users").with_scope(fixture_scope())
}

/// Numeric record rows keyed by op slot: `u` = slot 0, `b` = slot 1. Each
/// row is a tag-22 full-record `{22:{0:BIN(DVal map)}}` envelope whose map is
/// keyed by the fixture field IDs (`id` = 1, `name` = 2).
fn canned_response() -> Vec<u8> {
    let result = |id: i64, name: &str| {
        QueryResult::default().with_records(vec![QueryRecord::Full(
            DVal::Map({
                let mut row: TMap<FieldId, DVal> = new_map();
                row.insert(
                    FieldId::new(1).expect("fixture field id is nonzero"),
                    DVal::Int(id),
                );
                row.insert(
                    FieldId::new(2).expect("fixture field id is nonzero"),
                    DVal::String(name.to_string()),
                );
                row
            }),
            None,
        )])
    };
    let mut results = new_map();
    results.insert(OpSlot(0), result(1, "Ada"));
    results.insert(OpSlot(1), result(2, "Zed"));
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
    .expect("response encodes as numeric wire bytes");
    wire_decode::<BatchResponse>(&bytes).expect("canned response decodes strictly");
    bytes
}

/// A valid numeric reply whose slot-`slot` result carries `stats`.
fn numeric_stats_response(slot: u64, stats: QueryStats) -> Vec<u8> {
    let mut results = new_map();
    results.insert(OpSlot(slot), QueryResult::default().set_stats(Some(stats)));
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
    .expect("stats response encodes as numeric wire bytes");
    wire_decode::<BatchResponse>(&bytes).expect("stats response decodes strictly");
    bytes
}

/// A valid numeric reply whose slot-`slot` result carries `records_scanned`.
/// This is the row-14/row-7 wire contract shape; `response_affected` success
/// paths must be fed exactly this.
fn numeric_affected_response(slot: u64, count: u64) -> Vec<u8> {
    numeric_stats_response(
        slot,
        QueryStats {
            index_used: None,
            records_scanned: count,
            records_returned: 0,
            execution_time_us: 0,
        },
    )
}

fn gateway(response: Vec<u8>) -> Arc<RecordingDb> {
    Arc::new(RecordingDb {
        requests: Mutex::new(Vec::new()),
        response,
        mint: Mutex::new(MintState {
            next_id: 10,
            pairs: Vec::new(),
        }),
    })
}

async fn compiled(source: &str) -> WasmFunction {
    let options = CompileOptions {
        stage: ShamirStage::Procedures,
        ..CompileOptions::default()
    };
    let module = compile(source, &options).expect("procedure source compiles");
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
    let ctx = FnCtx::new().with_db(db, "main".to_string());
    let empty: TMap<String, QueryValue> = TMap::default();
    function
        .call(&ctx, &FnBatch::new(), &Params::from_map(empty))
        .await
}

/// kind 2 marker helper (`FunctionError::Compute("guest invalid argument: ..")`).
fn assert_invalid_argument(error: &FunctionError, marker: &str) {
    assert!(
        matches!(error, FunctionError::Compute(message)
            if message.contains(&format!("guest invalid argument: {marker}"))),
        "expected invalid-argument marker {marker}, got {error}"
    );
}

/// kind 3 guest codec marker helper
/// (`FunctionError::Compute("guest codec: u64")`).
fn assert_guest_codec_u64(error: &FunctionError, field: &str) {
    assert!(
        matches!(error, FunctionError::Compute(message) if message.contains("guest codec: u64")),
        "expected guest codec u64 failure for {field}, got {error}"
    );
}

/// Typed gateway refusal helper (`FunctionError::DbRefused`).
fn assert_gateway_refusal(error: &FunctionError, marker: &str) {
    match error {
        FunctionError::DbRefused { message, .. } => assert!(
            message.contains(marker),
            "expected gateway refusal containing {marker:?}, got {message}"
        ),
        other => panic!("expected typed gateway refusal containing {marker:?}, got {other}"),
    }
}

fn assert_matches_native_batch(guest_bytes: &[u8], batch: &Batch) -> Vec<OpSlot> {
    let native_request = batch
        .try_build()
        .expect("native batch builds typed request");
    let expected_wire_bytes = batch
        .to_msgpack()
        .expect("native batch encodes numeric wire bytes");
    assert_eq!(
        guest_bytes,
        expected_wire_bytes.as_slice(),
        "gateway receives exact numeric wire bytes from native typed batch"
    );
    let typed_request_slots: Vec<OpSlot> = native_request.queries.keys().copied().collect();
    let gateway_request: BatchRequest =
        wire_decode(guest_bytes).expect("gateway request decodes as numeric BatchRequest");
    assert_eq!(
        gateway_request, native_request,
        "gateway receives typed batch"
    );
    typed_request_slots
}

const READ_ONE: &str = "@entry procedure users() -> i64 {\n\
     let b = batch_read(batch(), \"u\", \"users\", { role: \"admin\" });\n\
     let resp = db_execute(request(b));\n\
     let rows: [{ id: i64, name: string }]? = response_rows(resp, \"u\");\n\
     if (is_null(rows)) { return -1; }\n\
     return to_i64(len(unwrap(rows)));\n\
     }\n";

#[tokio::test]
async fn batch_read_sends_the_exact_dto_and_projects_the_rows() {
    let function = compiled(READ_ONE).await;
    let db = gateway(canned_response());
    // derivation: the canned answer holds one row for alias `u`.
    assert_eq!(
        call_with(&function, Arc::clone(&db))
            .await
            .expect("read succeeds"),
        int(1)
    );
    let requests = db.requests.lock().expect("requests lock");
    assert_eq!(requests.len(), 1);
    let mut native = Batch::new();
    native.query(
        "u",
        users_query()
            .where_eq("role", "admin")
            .build()
            .expect("native query builds"),
    );
    assert_eq!(
        assert_matches_native_batch(&requests[0], &native),
        vec![OpSlot(0)]
    );
}

#[tokio::test]
async fn batch_with_id_insert_and_two_filters_encodes_every_shape() {
    let function = compiled(
        "@entry procedure mixed() -> i64 {\n\
         let b = batch_id(batch(), \"req-1\");\n\
         let b2 = batch_insert(b, \"a\", \"users\", { name: \"Zed\" });\n\
         let b3 = batch_read(b2, \"b\", \"users\", { name: \"Zed\", role: \"admin\" });\n\
         let b4 = batch_read(b3, \"c\", \"users\", 7);\n\
         let b5 = batch_read(b4, \"d\", \"users\", null);\n\
         let resp = db_execute(request(b5));\n\
         let rows: [{ id: i64, name: string }]? = response_inserted(resp, \"b\");\n\
         if (is_null(rows)) { return -1; }\n\
         return to_i64(len(unwrap(rows)));\n\
         }\n",
    )
    .await;
    let db = gateway(canned_response());
    assert_eq!(
        call_with(&function, Arc::clone(&db))
            .await
            .expect("batch succeeds"),
        int(1)
    );
    let requests = db.requests.lock().expect("requests lock");
    assert_eq!(requests.len(), 1);
    let mut native = Batch::new();
    native.id(1);
    native
        .try_insert(
            "a",
            insert("users").row(
                doc()
                    .set("name", "Zed")
                    .expect("native insert document builds"),
            ),
            fixture_scope().as_ref(),
        )
        .expect("native insert builds");
    native.query(
        "b",
        users_query()
            .where_eq("name", "Zed")
            .where_eq("role", "admin")
            .build()
            .expect("native query builds"),
    );
    native.query(
        "c",
        users_query()
            .where_eq("id", 7)
            .build()
            .expect("native query builds"),
    );
    native.query("d", users_query().build().expect("native query builds"));
    assert_eq!(
        assert_matches_native_batch(&requests[0], &native),
        vec![OpSlot(0), OpSlot(1), OpSlot(2), OpSlot(3)]
    );
}

#[tokio::test]
async fn a_missing_alias_reads_as_null() {
    let function = compiled(
        "@entry procedure missing() -> i64 {\n\
         let b = batch_read(batch(), \"u\", \"users\", null);\n\
         let resp = db_execute(request(b));\n\
         let rows: [{ id: i64 }]? = response_rows(resp, \"nope\");\n\
         if (is_null(rows)) { return -1; }\n\
         return 0;\n\
         }\n",
    )
    .await;
    // derivation: the answer has no `nope` alias, so the projection sees null.
    assert_eq!(
        call_with(&function, gateway(canned_response()))
            .await
            .expect("missing alias is null"),
        int(-1)
    );
}

#[tokio::test]
async fn malformed_answer_is_refused_by_the_gateway() {
    let function = compiled(READ_ONE).await;
    let broken = map_of(&[("id", QueryValue::Null)])
        .to_bytes()
        .expect("encodes")
        .to_vec();
    let error = call_with(&function, gateway(broken))
        .await
        .expect_err("malformed reply must fail");
    assert_gateway_refusal(&error, "execute: response decode error");
}

#[tokio::test]
async fn invalid_and_duplicate_aliases_are_rejected() {
    let duplicate = compiled(
        "@entry procedure dup() -> i64 {\n\
         let b = batch_read(batch(), \"a\", \"users\", null);\n\
         let c = batch_read(b, \"a\", \"users\", null);\n\
         return 0;\n\
         }\n",
    )
    .await;
    let error = call_with(&duplicate, gateway(canned_response()))
        .await
        .expect_err("duplicate alias must fail");
    // derivation: the second append finds `a` among the existing keys.
    assert_invalid_argument(&error, "alias");
    for bad in ["", "1abc", "a-b", "a b"] {
        let source = format!(
            "@entry procedure bad() -> i64 {{\n\
             let b = batch_read(batch(), \"{bad}\", \"users\", null);\n\
             return 0;\n\
             }}\n"
        );
        let function = compiled(&source).await;
        let error = call_with(&function, gateway(canned_response()))
            .await
            .expect_err("invalid alias must fail");
        // derivation: empty, a leading digit and non-identifier bytes fail
        // the 1..=64 identifier check.
        assert_invalid_argument(&error, "alias");
    }
}

#[tokio::test]
async fn queries_keep_the_insertion_order_of_the_builder_calls() {
    // derivation: the server runs independent queries in the order of the
    // encoded `queries` map, so the guest must not sort the aliases: the
    // insert named `zeta` is added first and has to stay first.
    let function = compiled(
        "@entry procedure ordered() -> i64 {\n\
         let b = batch_insert(batch(), \"zeta\", \"users\", { name: \"Zed\" });\n\
         let b2 = batch_read(b, \"alpha\", \"users\", null);\n\
         let b3 = batch_read(b2, \"mid\", \"users\", null);\n\
         let resp = db_execute(request(b3));\n\
         let rows: [{ id: i64, name: string }]? = response_rows(resp, \"alpha\");\n\
         if (is_null(rows)) { return -1; }\n\
         return 0;\n\
         }\n",
    )
    .await;
    let db = gateway(canned_response());
    call_with(&function, Arc::clone(&db))
        .await
        .expect("batch succeeds");
    let requests = db.requests.lock().expect("requests lock");
    assert_eq!(requests.len(), 1);
    let mut native = Batch::new();
    let scope = fixture_scope();
    native
        .try_insert(
            "zeta",
            insert("users").row(
                doc()
                    .set("name", "Zed")
                    .expect("native insert document builds"),
            ),
            scope.as_ref(),
        )
        .expect("native insert builds");
    native.query("alpha", users_query().build().expect("native query builds"));
    native.query("mid", users_query().build().expect("native query builds"));
    assert_eq!(
        assert_matches_native_batch(&requests[0], &native),
        vec![OpSlot(0), OpSlot(1), OpSlot(2)]
    );
}

const MUTATION_PLAN: &str = r#"@entry procedure mutate(owner: i64, status: string) -> i64 {
    let changes: { profile: { active: bool, city: string }, tags: [string] } = { profile: { active: true, city: "Paris" }, tags: ["vip", "paid"] };
    let b = batch_update(batch(), "zeta", "profiles", { owner: owner, status: status }, changes);
    let b2 = batch_delete(b, "alpha", "sessions", { owner: owner });
    let b3 = batch_update(b2, "mid", "profiles", { id: 7 }, { status: "archived" });
    let resp = db_execute(request(b3));
    let affected: i64? = response_affected(resp, "zeta");
    if (is_null(affected)) { return -1; }
    return unwrap(affected);
}"#;

/// The guest builds a mixed update/delete plan whose native counterpart uses
/// only the public typed builders; this pins operation DTOs, predicate
/// conjunctions, nested values and source insertion order at the byte boundary.
#[tokio::test]
async fn batch_update_delete_match_native_builder_bytes_and_keep_order() {
    let function = compiled(MUTATION_PLAN).await;
    let db = gateway(numeric_affected_response(0, 3));
    let db_gateway: Arc<dyn DbGateway> = db.clone();
    let ctx = FnCtx::new().with_db(db_gateway, "main".to_string());
    let params: TMap<String, QueryValue> = [
        ("owner".to_string(), int(42)),
        ("status".to_string(), text("active")),
    ]
    .into_iter()
    .collect();
    assert_eq!(
        function
            .call(&ctx, &FnBatch::new(), &Params::from_map(params))
            .await
            .expect("mutation plan executes"),
        int(3)
    );

    let requests = db.requests.lock().expect("requests lock");
    assert_eq!(requests.len(), 1);
    let mut native = Batch::new();
    let scope = fixture_scope();
    native
        .try_update(
            "zeta",
            update("profiles")
                .where_(and(vec![
                    eq(scope.as_ref(), "owner", 42_i64).expect("native update filter lowers"),
                    eq(scope.as_ref(), "status", "active").expect("native update filter lowers"),
                ]))
                .set(
                    doc()
                        .set_dval(
                            "profile",
                            DVal::Map({
                                let mut profile: TMap<FieldId, DVal> = new_map();
                                profile.insert(
                                    FieldId::new(8).expect("fixture field id is nonzero"),
                                    DVal::Bool(true),
                                );
                                profile.insert(
                                    FieldId::new(9).expect("fixture field id is nonzero"),
                                    DVal::String("Paris".to_owned()),
                                );
                                profile
                            }),
                        )
                        .set("tags", QueryValue::List(vec![text("vip"), text("paid")]))
                        .expect("native update document builds"),
                )
                .scoped(Rc::clone(&scope)),
        )
        .expect("native update builds");
    native
        .try_delete(
            "alpha",
            delete("sessions")
                .where_(eq(scope.as_ref(), "owner", 42_i64).expect("native delete filter lowers")),
        )
        .expect("native delete builds");
    native
        .try_update(
            "mid",
            update("profiles")
                .where_(eq(scope.as_ref(), "id", 7_i64).expect("native update filter lowers"))
                .set(doc().set("status", "archived").expect("native set builds"))
                .scoped(Rc::clone(&scope)),
        )
        .expect("native update builds");

    assert_eq!(
        assert_matches_native_batch(&requests[0], &native),
        vec![OpSlot(0), OpSlot(1), OpSlot(2)]
    );
}

/// The mutation intrinsics reuse the existing single `db_execute` import;
/// `response_affected` is guest-side projection, not a new host operation.
/// Derivation: `raise_error` + `db_execute` + the three dictionary imports
/// (`db_dictionary`, `db_touch_fields`, `db_refresh`) that the FieldId-based
/// record filters and the document normalization of `batch_update`/
/// `batch_delete` require.
#[test]
fn batch_mutations_do_not_add_a_host_import() {
    let options = CompileOptions {
        stage: ShamirStage::Procedures,
        ..CompileOptions::default()
    };
    let module = compile(MUTATION_PLAN, &options).expect("mutation source compiles");
    assert_eq!(module.report.import_count, 5);
}

const AFFECTED_ONE: &str = r#"@entry procedure affected() -> i64 {
    let b = batch_update(batch(), "u", "users", { id: 7 }, { active: true });
    let resp = db_execute(request(b));
    let count: i64? = response_affected(resp, "u");
    if (is_null(count)) { return -1; }
    return unwrap(count);
}"#;

#[tokio::test]
async fn response_affected_projects_zero_and_i64_max() {
    let function = compiled(AFFECTED_ONE).await;
    for count in [0, i64::MAX] {
        let observed = call_with(
            &function,
            gateway(numeric_affected_response(
                0,
                u64::try_from(count).expect("count fits u64"),
            )),
        )
        .await
        .expect("valid affected count projects");
        assert_eq!(observed, int(count));
    }
}

#[tokio::test]
async fn response_affected_missing_alias_is_null_only_with_results_map() {
    let function = compiled(
        r#"@entry procedure missing() -> i64 {
    let b = batch_delete(batch(), "d", "sessions", { owner: 7 });
    let resp = db_execute(request(b));
    let count: i64? = response_affected(resp, "absent");
    if (is_null(count)) { return -1; }
    return unwrap(count);
}"#,
    )
    .await;
    // A valid numeric results map with no entry for the projected slot
    // represents no result; a root missing `results` is refused by the
    // gateway instead of becoming null.
    let result = call_with(&function, gateway(numeric_empty_results_response()))
        .await
        .expect("missing alias in a valid results map is nullable");
    assert_eq!(result, int(-1));

    let malformed = map_of(&[])
        .to_bytes()
        .expect("malformed response fixture encodes")
        .to_vec();
    let error = call_with(&function, gateway(malformed))
        .await
        .expect_err("missing results root must not become null");
    assert_gateway_refusal(&error, "execute: response decode error");
}

fn numeric_empty_results_response() -> Vec<u8> {
    let bytes = wire_encode(
        &BatchResponse::default()
            .with_id(0)
            .with_results(new_map())
            .with_execution_plan(Vec::new())
            .with_execution_time_us(0)
            .with_edge_provenance(Default::default())
            .with_transaction(None)
            .with_interner_delta(Default::default()),
    )
    .expect("empty results response encodes as numeric wire bytes");
    wire_decode::<BatchResponse>(&bytes).expect("empty results response decodes strictly");
    bytes
}

#[tokio::test]
async fn response_affected_refuses_malformed_replies_and_over_range_stats() {
    let function = compiled(AFFECTED_ONE).await;
    let truncated = {
        let mut bytes = numeric_affected_response(0, 1);
        bytes.pop();
        bytes
    };
    let malformed = [
        (
            "non-map root",
            QueryValue::List(Vec::new())
                .to_bytes()
                .expect("malformed response root encodes")
                .to_vec(),
        ),
        (
            "empty root map",
            map_of(&[])
                .to_bytes()
                .expect("malformed response encodes")
                .to_vec(),
        ),
        ("truncated numeric response", truncated),
    ];
    for (case, response) in malformed {
        let error = call_with(&function, gateway(response))
            .await
            .expect_err(case);
        assert_gateway_refusal(&error, "execute: response decode error");
    }

    for field in ["records_scanned", "records_returned", "execution_time_us"] {
        let stats = QueryStats {
            index_used: None,
            records_scanned: if field == "records_scanned" {
                u64::MAX
            } else {
                0
            },
            records_returned: if field == "records_returned" {
                u64::MAX
            } else {
                0
            },
            execution_time_us: if field == "execution_time_us" {
                u64::MAX
            } else {
                0
            },
        };
        let error = call_with(&function, gateway(numeric_stats_response(0, stats)))
            .await
            .expect_err("over-range stat must fail");
        // the host accepts u64::MAX; the guest decoder rejects the wire value
        assert_guest_codec_u64(&error, field);
    }

    let mut results = new_map();
    results.insert(OpSlot(0), QueryResult::default());
    let over_range_time = wire_encode(
        &BatchResponse::default()
            .with_id(0)
            .with_results(results)
            .with_execution_plan(Vec::new())
            .with_execution_time_us(u64::MAX)
            .with_edge_provenance(Default::default())
            .with_transaction(None)
            .with_interner_delta(Default::default()),
    )
    .expect("over-range execution_time_us response encodes");
    wire_decode::<BatchResponse>(&over_range_time).expect("response decodes strictly");
    let error = call_with(&function, gateway(over_range_time))
        .await
        .expect_err("over-range execution_time_us must fail");
    assert_guest_codec_u64(&error, "execution_time_us");
}

/// The dictionary snapshot and the batch response are decoded into the cell
/// window the entry arguments were first decoded into.
#[tokio::test]
async fn parameters_survive_dictionary_and_response_decoding() {
    let bodies = [
        "let b = batch_insert(batch(), \"a\", \"users\", { name: \"Zed\" });",
        "let b = batch_read(batch(), \"u\", \"users\", null);\n\
         let resp = db_execute(request(b));\n\
         let rows: [{ id: i64, name: string }]? = response_rows(resp, \"u\");",
    ];
    for body in bodies {
        let function = compiled(&format!(
            "@entry procedure keep(owner: string, code: i64?) \
             -> {{ code: i64?, owner: string }} {{\n\
             {body}\n\
             return {{ code: code, owner: owner }};\n\
             }}\n"
        ))
        .await;
        let mut params: TMap<String, QueryValue> = TMap::default();
        params.insert("owner".to_string(), text("keep-owner"));
        params.insert("code".to_string(), int(42));
        let db: Arc<dyn DbGateway> = gateway(canned_response());
        let ctx = FnCtx::new().with_db(db, "main".to_string());
        assert_eq!(
            function
                .call(&ctx, &FnBatch::new(), &Params::from_map(params))
                .await
                .expect("parameters and a decoded host payload"),
            map_of(&[("code", int(42)), ("owner", text("keep-owner"))]),
            "{body}"
        );
    }
}
