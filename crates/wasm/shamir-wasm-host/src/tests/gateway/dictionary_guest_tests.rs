//! Compiled `shamir` procedures against a live-like dictionary: another
//! client registers fields between the dump and the guest's touch, and a
//! reply may grow between the probe and the fetch pass of an import.

use crate::gateway::db_gateway::{DbGateway, DbGatewayError};
use crate::{
    AdmissionPolicy, FnBatch, FnCtx, FunctionError, Params, ShamirFunction, TierMode, WasmEngine,
    WasmFunction, WasmLimits,
};
use shamir_lang::{compile, CompileOptions, Stage};
use shamir_query_builder::shamir_query_types::batch::BatchResponse;
use shamir_query_builder::shamir_query_types::read::{FieldId, OpSlot, QueryRecord, QueryResult};
use shamir_query_builder::shamir_query_types::wire::codec::wire_encode;
use shamir_query_builder::shamir_query_types::write::DVal;
use shamir_query_builder::write::dict::DictionarySnapshot;
use shamir_types::types::common::{new_map, TMap};
use shamir_types::types::value::QueryValue;
use std::sync::{Arc, Mutex};

const PROCEDURE: &str = r#"@entry procedure p() -> i64 {
    let b = batch_read(batch(), "u", "users", { name: "x" });
    let resp = db_execute(request(b));
    let rows: [{ id: i64, other: string }]? = response_rows(resp, "u");
    if (is_null(rows)) { return -1; }
    return to_i64(len(unwrap(rows)));
}"#;

/// Reply growth between two calls of one import.
#[derive(Clone, Copy, PartialEq)]
enum Growth {
    None,
    /// The second touch reply is longer than the probed one.
    TouchOnce,
    /// The second refresh reply is longer than the probed one.
    RefreshOnce,
    /// Every refresh reply is longer than the one before.
    RefreshAlways,
}

/// Field 2 (`other`) belongs to another client: it exists when the guest
/// touches `name`, which therefore gets id 3.
struct GrowingDb {
    growth: Growth,
    touches: Mutex<u64>,
    refreshes: Mutex<Vec<u64>>,
}

fn snapshot(watermark: u64, pairs: Vec<(u64, String)>) -> Vec<u8> {
    DictionarySnapshot {
        repo: "main".to_owned(),
        inc: [0u8; 16],
        watermark,
        pairs,
    }
    .encode()
    .expect("snapshot encodes")
}

#[async_trait::async_trait]
impl DbGateway for GrowingDb {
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

    async fn execute(&self, _: &[u8]) -> Result<Vec<u8>, DbGatewayError> {
        let mut row: TMap<FieldId, DVal> = new_map();
        row.insert(FieldId::new(1).expect("nonzero"), DVal::Int(5));
        row.insert(
            FieldId::new(2).expect("nonzero"),
            DVal::String("y".to_string()),
        );
        let mut results = new_map();
        results.insert(
            OpSlot(0),
            QueryResult::default().with_records(vec![QueryRecord::Full(DVal::Map(row), None)]),
        );
        wire_encode(
            &BatchResponse::default()
                .with_id(0)
                .with_results(results)
                .with_execution_plan(Vec::new())
                .with_execution_time_us(0)
                .with_edge_provenance(Default::default())
                .with_transaction(None)
                .with_interner_delta(Default::default()),
        )
        .map_err(|e| DbGatewayError::Execution(e.to_string()))
    }

    async fn dictionary(&self, _: &str) -> Result<Vec<u8>, DbGatewayError> {
        Ok(snapshot(1, vec![(1, "id".to_string())]))
    }

    async fn touch_fields(&self, _: &str, _: &[u8]) -> Result<Vec<u8>, DbGatewayError> {
        let mut touches = self.touches.lock().expect("touch lock");
        *touches += 1;
        // 127 encodes in one byte, 200 in two.
        let watermark = match (self.growth, *touches) {
            (Growth::TouchOnce, 1) => 127,
            (Growth::TouchOnce, _) => 200,
            _ => 3,
        };
        Ok(snapshot(watermark, vec![(3, "name".to_string())]))
    }

    async fn refresh(&self, _: &str, since: u64) -> Result<Vec<u8>, DbGatewayError> {
        let mut refreshes = self.refreshes.lock().expect("refresh lock");
        refreshes.push(since);
        let call = refreshes.len() as u64;
        let mut pairs: Vec<(u64, String)> = [(2, "other"), (3, "name")]
            .into_iter()
            .filter(|(id, _)| *id > since)
            .map(|(id, name)| (id, name.to_string()))
            .collect();
        let extra = match self.growth {
            Growth::RefreshOnce => u64::from(call > 1),
            Growth::RefreshAlways => call,
            Growth::None | Growth::TouchOnce => 0,
        };
        pairs.extend((0..extra).map(|i| (10 + i, format!("pad{i}"))));
        Ok(snapshot(3 + 100, pairs))
    }
}

async fn run(growth: Growth) -> (Result<QueryValue, FunctionError>, Arc<GrowingDb>) {
    let module = compile(
        PROCEDURE,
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
    let db = Arc::new(GrowingDb {
        growth,
        touches: Mutex::new(0),
        refreshes: Mutex::new(Vec::new()),
    });
    let gateway: Arc<dyn DbGateway> = Arc::clone(&db) as Arc<dyn DbGateway>;
    let ctx = FnCtx::new().with_db(gateway, "main".to_string());
    let params: TMap<String, QueryValue> = TMap::default();
    let outcome = function
        .call(&ctx, &FnBatch::new(), &Params::from_map(params))
        .await;
    (outcome, db)
}

#[tokio::test]
async fn a_touch_does_not_move_the_watermark() {
    let (outcome, db) = run(Growth::None).await;
    assert_eq!(outcome.expect("foreign field resolves"), QueryValue::Int(1));
    let refreshes = db.refreshes.lock().expect("refresh lock");
    // probe and fetch, both above the dump's watermark
    assert_eq!(*refreshes, vec![1, 1]);
}

#[tokio::test]
async fn a_touch_reply_that_grew_is_fetched_again() {
    let (outcome, db) = run(Growth::TouchOnce).await;
    assert_eq!(outcome.expect("grown touch reply"), QueryValue::Int(1));
    assert_eq!(*db.touches.lock().expect("touch lock"), 3);
}

#[tokio::test]
async fn a_refresh_reply_that_grew_is_fetched_again() {
    let (outcome, db) = run(Growth::RefreshOnce).await;
    assert_eq!(outcome.expect("grown refresh reply"), QueryValue::Int(1));
    assert_eq!(db.refreshes.lock().expect("refresh lock").len(), 3);
}

#[tokio::test]
async fn a_reply_that_never_stops_growing_is_refused() {
    let (outcome, db) = run(Growth::RefreshAlways).await;
    let error = outcome.expect_err("bounded retries");
    assert!(
        matches!(&error, FunctionError::Compute(message)
            if message.contains("guest invalid argument: field resolution failed")),
        "unexpected error: {error}"
    );
    // one probe and four fetches
    assert_eq!(db.refreshes.lock().expect("refresh lock").len(), 5);
}
