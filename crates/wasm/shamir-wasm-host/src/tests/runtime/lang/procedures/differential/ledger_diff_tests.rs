//! Differential oracle: every `BatchOp` variant the coverage ledger classifies
//! `Exposed` is built once through the `shamir` language's typed builder
//! intrinsics and once through the Rust `shamir-query-builder`, then compared
//! at the numeric wire boundary.
//!
//! The guest procedure runs on the real wasm host against a recording gateway;
//! the bytes handed to `db_execute` are decoded as a typed `BatchRequest`,
//! re-encoded and compared byte-for-byte with the native builder's request.
//! A drift in the language lowering or in the native builder fails both the
//! byte comparison and the decoded-op comparison. A ledger variant that moves
//! from `NotExposed`/`NotExposedGatewayAccepts` to `Exposed` without a case
//! below fails the state test before any wasm runs.

use std::rc::Rc;
use std::sync::{Arc, Mutex};

use crate::gateway::db_gateway::{DbGateway, DbGatewayError};
use crate::{
    AdmissionPolicy, FnBatch, FnCtx, Params, ShamirFunction, TierMode, WasmEngine, WasmFunction,
    WasmLimits,
};
use shamir_lang::{compile, CompileOptions, Stage};
use shamir_query_builder::batch::Batch;
use shamir_query_builder::dict::{FieldResolver, LocalFieldDictionary};
use shamir_query_builder::filter::eq;
use shamir_query_builder::query::Query;
use shamir_query_builder::write::dict::DictionarySnapshot;
use shamir_query_builder::write::{delete, doc, insert, update};
use shamir_query_types::batch::{BatchOp, BatchRequest, BatchResponse};
use shamir_query_types::read::{FieldId, OpSlot};
use shamir_query_types::wire::codec::{wire_decode, wire_encode};
use shamir_types::types::common::{new_map, TMap};
use shamir_types::types::value::QueryValue;

use super::ledger::{
    all_variants, classify, variant_index, variant_name, Classification, VARIANT_COUNT,
};

const READ_SOURCE: &str = r#"@entry procedure differential_read() -> i64 {
    let b = batch_read(batch(), "u", "users", { role: "admin" });
    let resp = db_execute(request(b));
    return 0;
}"#;

const INSERT_SOURCE: &str = r#"@entry procedure differential_insert() -> i64 {
    let b = batch_insert(batch(), "i", "users", { name: "Zed" });
    let resp = db_execute(request(b));
    return 0;
}"#;

const UPDATE_SOURCE: &str = r#"@entry procedure differential_update() -> i64 {
    let b = batch_update(batch(), "u", "users", { id: 1 }, { name: "x" });
    let resp = db_execute(request(b));
    return 0;
}"#;

const DELETE_SOURCE: &str = r#"@entry procedure differential_delete() -> i64 {
    let b = batch_delete(batch(), "d", "users", { id: 1 });
    let resp = db_execute(request(b));
    return 0;
}"#;

#[derive(Debug, Clone, Copy)]
enum DifferentialCase {
    Read,
    Insert,
    Update,
    Delete,
}

impl DifferentialCase {
    const ALL: [Self; 4] = [Self::Read, Self::Insert, Self::Update, Self::Delete];

    fn variant(self) -> &'static str {
        match self {
            Self::Read => "Read",
            Self::Insert => "Insert",
            Self::Update => "Update",
            Self::Delete => "Delete",
        }
    }

    fn source(self) -> &'static str {
        match self {
            Self::Read => READ_SOURCE,
            Self::Insert => INSERT_SOURCE,
            Self::Update => UPDATE_SOURCE,
            Self::Delete => DELETE_SOURCE,
        }
    }

    fn native(self) -> Batch {
        match self {
            Self::Read => native_read(),
            Self::Insert => native_insert(),
            Self::Update => native_update(),
            Self::Delete => native_delete(),
        }
    }
}

fn case_for_variant(op: &BatchOp) -> Option<DifferentialCase> {
    match op {
        BatchOp::Read(_) => Some(DifferentialCase::Read),
        BatchOp::Insert(_) => Some(DifferentialCase::Insert),
        BatchOp::Update(_) => Some(DifferentialCase::Update),
        BatchOp::Delete(_) => Some(DifferentialCase::Delete),
        _ => None,
    }
}

#[test]
fn ledger_states_and_differential_cases_agree() {
    let mut indices = Vec::new();
    for op in all_variants() {
        let name = variant_name(&op);
        indices.push(variant_index(&op));
        match classify(&op) {
            Classification::Exposed { builtins, probe } => {
                assert!(
                    !builtins.is_empty() && !probe.is_empty(),
                    "BatchOp::{name}: Exposed must name builtins and a probe"
                );
                let case = case_for_variant(&op).unwrap_or_else(|| {
                    panic!(
                        "BatchOp::{name} is Exposed in the ledger but has no differential \
                         case: add a DifferentialCase arm, its source and its native builder"
                    )
                });
                assert_eq!(
                    case.variant(),
                    name.as_str(),
                    "BatchOp::{name}: differential case reports the wrong variant"
                );
                assert!(
                    !case.source().is_empty(),
                    "BatchOp::{name}: differential case must carry a procedure source"
                );
            }
            Classification::NotExposed(reason)
            | Classification::NotExposedGatewayAccepts(reason) => {
                assert!(
                    case_for_variant(&op).is_none(),
                    "BatchOp::{name}: ledger says NotExposed ({reason}) but a differential \
                     case still exists; update case_for_variant"
                );
            }
        }
    }
    indices.sort_unstable();
    let expected: Vec<usize> = (0..VARIANT_COUNT).collect();
    assert_eq!(
        indices, expected,
        "the ledger loop must visit every BatchOp variant exactly once"
    );
}

#[tokio::test]
async fn every_exposed_variant_matches_the_native_builder_through_the_wire_codec() {
    let mut checked = 0usize;
    for op in all_variants() {
        let name = variant_name(&op);
        match classify(&op) {
            Classification::Exposed { .. } => {
                let case = case_for_variant(&op).unwrap_or_else(|| {
                    panic!("BatchOp::{name} is Exposed in the ledger but has no differential case")
                });
                let guest_bytes = recorded_request(case.source()).await;
                let native = case.native();
                assert_request_matches_native(case, &guest_bytes, &native);
                checked += 1;
            }
            Classification::NotExposed(_) | Classification::NotExposedGatewayAccepts(_) => {}
        }
    }
    assert_eq!(
        checked,
        DifferentialCase::ALL.len(),
        "every differential case must correspond to an Exposed ledger variant"
    );
}

/// Records the numeric `BatchRequest` bytes handed to `db_execute` and answers
/// with a valid empty numeric `BatchResponse`.
struct DifferentialDb {
    requests: Mutex<Vec<Vec<u8>>>,
}

#[async_trait::async_trait]
impl DbGateway for DifferentialDb {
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
        Ok(empty_numeric_response())
    }

    async fn dictionary(&self, _: &str) -> Result<Vec<u8>, DbGatewayError> {
        Ok(fixture_dictionary_payload())
    }
}

async fn recorded_request(source: &str) -> Vec<u8> {
    let options = CompileOptions {
        stage: Stage::Procedures,
        ..CompileOptions::default()
    };
    let module = compile(source, &options).expect("differential procedure compiles");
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
    let db = Arc::new(DifferentialDb {
        requests: Mutex::new(Vec::new()),
    });
    let db_gateway: Arc<dyn DbGateway> = db.clone();
    let ctx = FnCtx::new().with_db(db_gateway, "main".to_string());
    let empty: TMap<String, QueryValue> = TMap::default();
    assert_eq!(
        function
            .call(&ctx, &FnBatch::new(), &Params::from_map(empty))
            .await
            .expect("differential procedure executes"),
        QueryValue::Int(0),
        "differential procedure returns 0"
    );
    let mut requests = db.requests.lock().expect("requests lock");
    assert_eq!(requests.len(), 1, "procedure must call db_execute once");
    requests.pop().expect("recorded request")
}

fn assert_request_matches_native(case: DifferentialCase, guest_bytes: &[u8], native: &Batch) {
    let native_request = native
        .try_build()
        .expect("native batch builds a typed BatchRequest");
    let native_bytes = native
        .to_msgpack()
        .expect("native batch encodes numeric wire bytes");
    let guest_request: BatchRequest = wire_decode(guest_bytes).unwrap_or_else(|error| {
        panic!(
            "BatchOp::{}: guest request does not decode as a numeric BatchRequest: {error}",
            case.variant()
        )
    });
    let guest_reencoded = wire_encode(&guest_request)
        .expect("decoded guest BatchRequest re-encodes as numeric wire bytes");
    assert_eq!(
        guest_bytes,
        native_bytes.as_slice(),
        "BatchOp::{}: guest request bytes differ from the Rust builder bytes",
        case.variant()
    );
    assert_eq!(
        guest_reencoded,
        native_bytes,
        "BatchOp::{}: re-encoded guest request bytes differ from the Rust builder bytes",
        case.variant()
    );
    assert_eq!(
        guest_request,
        native_request,
        "BatchOp::{}: decoded guest BatchRequest differs from the Rust builder request",
        case.variant()
    );
    let guest_entry = guest_request.queries.get(&OpSlot(0)).unwrap_or_else(|| {
        panic!(
            "BatchOp::{}: guest request has no op slot 0",
            case.variant()
        )
    });
    let native_entry = native_request.queries.get(&OpSlot(0)).unwrap_or_else(|| {
        panic!(
            "BatchOp::{}: native request has no op slot 0",
            case.variant()
        )
    });
    assert_eq!(
        guest_entry.op,
        native_entry.op,
        "BatchOp::{}: decoded guest op differs from the Rust builder op",
        case.variant()
    );
}

fn users_query() -> Query {
    Query::from("users").with_scope(fixture_scope())
}

fn native_read() -> Batch {
    let mut batch = Batch::new();
    batch.query(
        "u",
        users_query()
            .where_eq("role", "admin")
            .build()
            .expect("native read query builds"),
    );
    batch
}

fn native_insert() -> Batch {
    let mut batch = Batch::new();
    let scope = fixture_scope();
    batch
        .try_insert(
            "i",
            insert("users").row(
                doc()
                    .set("name", "Zed")
                    .expect("native insert document builds"),
            ),
            scope.as_ref(),
        )
        .expect("native insert builds");
    batch
}

fn native_update() -> Batch {
    let mut batch = Batch::new();
    let scope = fixture_scope();
    batch
        .try_update(
            "u",
            update("users")
                .where_(eq(scope.as_ref(), "id", 1_i64).expect("native update filter lowers"))
                .set(doc().set("name", "x").expect("native set document builds"))
                .scoped(Rc::clone(&scope)),
        )
        .expect("native update builds");
    batch
}

fn native_delete() -> Batch {
    let mut batch = Batch::new();
    let scope = fixture_scope();
    batch
        .try_delete(
            "d",
            delete("users")
                .where_(eq(scope.as_ref(), "id", 1_i64).expect("native delete filter lowers")),
        )
        .expect("native delete builds");
    batch
}

fn empty_numeric_response() -> Vec<u8> {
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
    .expect("empty response encodes as numeric wire bytes");
    wire_decode::<BatchResponse>(&bytes).expect("empty response decodes strictly");
    bytes
}

/// Dump-backed dictionary lowering every textual field spelling used by the
/// differential procedures to repo-published field IDs.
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

/// The fixture dictionary pairs served by `DifferentialDb::dictionary`,
/// mirroring `fixture_scope`'s id assignments; 9 is the fixture watermark.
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
