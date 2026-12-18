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

fn users_query() -> Query {
    Query::from("users").with_scope(fixture_scope())
}

/// Numeric record rows keyed by op slot: `u` = slot 0, `b` = slot 1. Each
/// row is a tag-22 full-record `{22:{0:BIN(DVal map)}}` envelope whose map is
/// keyed by the fixture field IDs (`id` = 1, `name` = 2).
fn canned_response() -> Vec<u8> {
    let result = |id: i64, name: &str| QueryResult {
        records: vec![QueryRecord::Full(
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
        )],
        ..Default::default()
    };
    let mut results = new_map();
    results.insert(OpSlot(0), result(1, "Ada"));
    results.insert(OpSlot(1), result(2, "Zed"));
    let bytes = wire_encode(&BatchResponse {
        id: 0,
        results,
        execution_plan: Vec::new(),
        execution_time_us: 0,
        edge_provenance: Default::default(),
        transaction: None,
        interner_delta: Default::default(),
    })
    .expect("response encodes as numeric wire bytes");
    wire_decode::<BatchResponse>(&bytes).expect("canned response decodes strictly");
    bytes
}

/// A valid numeric reply whose slot-`slot` result carries `records_scanned`.
/// This is the row-14/row-7 wire contract shape; `response_affected` success
/// paths must be fed exactly this.
fn numeric_affected_response(slot: u64, count: u64) -> Vec<u8> {
    let mut results = new_map();
    results.insert(
        OpSlot(slot),
        QueryResult {
            stats: Some(QueryStats {
                index_used: None,
                records_scanned: count,
                records_returned: 0,
                execution_time_us: 0,
            }),
            ..Default::default()
        },
    );
    let bytes = wire_encode(&BatchResponse {
        id: 0,
        results,
        execution_plan: Vec::new(),
        execution_time_us: 0,
        edge_provenance: Default::default(),
        transaction: None,
        interner_delta: Default::default(),
    })
    .expect("affected response encodes as numeric wire bytes");
    wire_decode::<BatchResponse>(&bytes).expect("affected response decodes strictly");
    bytes
}

fn gateway(response: Vec<u8>) -> Arc<RecordingDb> {
    Arc::new(RecordingDb {
        requests: Mutex::new(Vec::new()),
        response,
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

/// kind 3 marker helper (`FunctionError::Compute("guest codec: ..")`).
fn assert_codec(error: &FunctionError, marker: &str) {
    assert!(
        matches!(error, FunctionError::Compute(message)
            if message.contains(&format!("guest codec: {marker}"))),
        "expected codec marker {marker}, got {error}"
    );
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
async fn an_answer_without_results_is_a_codec_error() {
    let function = compiled(READ_ONE).await;
    let broken = map_of(&[("id", QueryValue::Null)])
        .to_bytes()
        .expect("encodes")
        .to_vec();
    // derivation: the walk `results -> alias -> records` fails at `results`
    // with the decode-class `arg` marker, never as null.
    let error = call_with(&function, gateway(broken))
        .await
        .expect_err("missing results must fail");
    assert_codec(&error, "arg");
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
/// `response_affected` is guest-side projection, not a new host import.
#[test]
fn batch_mutations_do_not_add_a_host_import() {
    let options = CompileOptions {
        stage: ShamirStage::Procedures,
        ..CompileOptions::default()
    };
    let module = compile(MUTATION_PLAN, &options).expect("mutation source compiles");
    // Derivation: `raise_error` plus the pre-existing `db_execute` import.
    assert_eq!(module.report.import_count, 2);
}

const AFFECTED_ONE: &str = r#"@entry procedure affected() -> i64 {
    let b = batch_update(batch(), "u", "users", { id: 7 }, { active: true });
    let resp = db_execute(request(b));
    let count: i64? = response_affected(resp, "u");
    if (is_null(count)) { return -1; }
    return unwrap(count);
}"#;

fn response_with_results(results: QueryValue) -> Vec<u8> {
    map_of(&[("results", results)])
        .to_bytes()
        .expect("response encodes")
        .to_vec()
}

fn response_with_entry(alias: &str, entry: QueryValue) -> Vec<u8> {
    response_with_results(map_of(&[(alias, entry)]))
}

fn affected_response_for(alias: &str, count: QueryValue) -> Vec<u8> {
    response_with_entry(
        alias,
        map_of(&[("stats", map_of(&[("records_scanned", count)]))]),
    )
}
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
    // represents no result; the same absence at the root/results boundary
    // is a kind-3 error below.
    let result = call_with(&function, gateway(numeric_empty_results_response()))
        .await
        .expect("missing alias in a valid results map is nullable");
    assert_eq!(result, int(-1));

    let error = call_with(&function, gateway(response_root_missing_results()))
        .await
        .expect_err("missing results root must not become null");
    assert_codec(&error, "arg");
}

fn numeric_empty_results_response() -> Vec<u8> {
    let bytes = wire_encode(&BatchResponse {
        id: 0,
        results: new_map(),
        execution_plan: Vec::new(),
        execution_time_us: 0,
        edge_provenance: Default::default(),
        transaction: None,
        interner_delta: Default::default(),
    })
    .expect("empty results response encodes as numeric wire bytes");
    wire_decode::<BatchResponse>(&bytes).expect("empty results response decodes strictly");
    bytes
}

fn response_root_missing_results() -> Vec<u8> {
    map_of(&[])
        .to_bytes()
        .expect("malformed response fixture encodes")
        .to_vec()
}

/// This is deliberately raw response data: `QueryValue` cannot represent an
/// unsigned integer above `i64::MAX`, and query construction remains builder-only.
fn response_with_u64_max_count() -> Vec<u8> {
    vec![
        0x81, 0xa7, b'r', b'e', b's', b'u', b'l', b't', b's', // root results map
        0x81, 0xa1, b'u', // results alias
        0x81, 0xa5, b's', b't', b'a', b't', b's', // alias stats map
        0x81, 0xaf, b'r', b'e', b'c', b'o', b'r', b'd', b's', b'_', b's', b'c', b'a', b'n', b'n',
        b'e', b'd', // count key
        0xcf, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, // u64::MAX
    ]
}

#[tokio::test]
async fn response_affected_rejects_malformed_and_invalid_projection_shapes_as_kind_three() {
    let function = compiled(AFFECTED_ONE).await;
    let malformed = [
        (
            "wrong response root type",
            QueryValue::List(Vec::new())
                .to_bytes()
                .expect("malformed response root encodes")
                .to_vec(),
        ),
        (
            "wrong results type",
            response_with_results(QueryValue::List(Vec::new())),
        ),
        ("missing stats", response_with_entry("u", map_of(&[]))),
        (
            "wrong stats type",
            response_with_entry("u", map_of(&[("stats", text("not a map"))])),
        ),
        (
            "missing count",
            response_with_entry("u", map_of(&[("stats", map_of(&[]))])),
        ),
        (
            "wrong count type",
            affected_response_for("u", text("not an integer")),
        ),
        ("negative count", affected_response_for("u", int(-1))),
        ("wrong alias entry type", response_with_entry("u", int(1))),
        (
            "unsigned count above i64::MAX",
            response_with_u64_max_count(),
        ),
    ];
    for (case, response) in malformed {
        let error = call_with(&function, gateway(response)).await.unwrap_err();
        assert_codec(
            &error,
            if case == "unsigned count above i64::MAX" {
                "u64"
            } else {
                "arg"
            },
        );
    }

    // Raw response bytes exercise the shared decoder's truncation rejection;
    // this is response decoding, not hand-built query/request construction.
    let truncated = vec![0x81, 0xa7, b'r', b'e', b's', b'u', b'l', b't', b's'];
    let error = call_with(&function, gateway(truncated))
        .await
        .expect_err("truncated response must fail decoding");
    assert_codec(&error, "trunc");
}
