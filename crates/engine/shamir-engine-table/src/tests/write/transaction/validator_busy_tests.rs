//! #2619 — a validator whose invocation pool has NO free place, driven
//! through a REAL id-keyed insert.
//!
//! The invocation pool is the WASM host's `CallGate` (see
//! `crates/wasm/shamir-wasm-host/src/runtime/context/call_gate.rs`): a call
//! waits for a place within its own deadline and answers
//! `FunctionError::Busy("no free place for the call within its deadline")`
//! when the pool stays saturated. The validator bridge maps that to the
//! `ServerBusy` wire code (`wasm_record_validator.rs:79-81`), the engine's
//! validator loop lifts it to `ValidatorFailure::Busy`
//! (`table_manager_validators.rs:569-574`), and the write path converts it
//! through `validator_failure_to_db_error` (`write_helpers.rs:47-50`) —
//! the busy code must SURVIVE that conversion as `DbError::ServerBusy`
//! (wire code `server_busy`), not collapse into a generic rejection.
//!
//! Instead of saturating a live pool (slow, racy), the test injects a
//! `ShamirFunction` stub whose `call` answers `FunctionError::Busy` — the
//! exact value the gate produces after its in-code deadline wait — through
//! `WasmRecordValidator`, so the whole real write path runs unchanged and
//! the test stays fast and deterministic (no sleeps).

use std::sync::Arc;

use async_trait::async_trait;
use shamir_engine_query::query::write::WriteResult;
use shamir_engine_repo::RepoWriteDomain;
use shamir_engine_validator::validator::{
    ValidatorBinding, ValidatorRegistry, WasmRecordValidator, WriteOp,
};
use shamir_query_builder::write;
use shamir_query_builder::write::field_dictionary::{DictError, FieldResolver};
use shamir_query_types::read::FieldId;
use shamir_storage::error::DbError;
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_storage::types::Store;
use shamir_tx::{IsolationLevel, TxContext, TxId};
use shamir_types::types::value::QueryValue;
use shamir_wasm_host::{FnBatch, FnCtx, FnResult, FunctionError, Params, ShamirFunction};

use crate::TableManager;

/// Stub guest invocation. `Err(FunctionError::Busy)` reproduces the
/// pool-exhausted answer of `CallGate::admit` after its deadline;
/// `Ok` is the healthy guest that the control test drives.
struct PoolStub {
    busy: bool,
}

#[async_trait]
impl ShamirFunction for PoolStub {
    async fn call(&self, _ctx: &FnCtx, _batch: &FnBatch, _params: &Params) -> FnResult<QueryValue> {
        if self.busy {
            Err(FunctionError::Busy(
                "no free place for the call within its deadline".to_string(),
            ))
        } else {
            Ok(QueryValue::Null)
        }
    }
}

struct Scope(Vec<(String, u64)>);

impl FieldResolver for Scope {
    fn field(&self, name: &str) -> Result<FieldId, DictError> {
        self.0
            .iter()
            .find(|(spelling, _)| spelling == name)
            .and_then(|(_, id)| FieldId::new(*id))
            .ok_or_else(|| DictError::UnknownField(name.to_owned()))
    }
}

/// A real table on a real write domain with one WASM-backed validator bound
/// to INSERT, backed by `stub`.
async fn table_with_validator(stub: Arc<PoolStub>, name: &str) -> TableManager {
    let domain = RepoWriteDomain::new(name);
    let data: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let info: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let mut tbl = TableManager::create_with_domain(
        name.to_string(),
        Arc::clone(&data),
        Arc::clone(&info),
        Arc::clone(&domain),
    )
    .await
    .expect("table manager with write domain");

    let registry = Arc::new(ValidatorRegistry::new());
    registry
        .register(
            validator_record_id(),
            "v",
            Arc::new(WasmRecordValidator::new(stub)),
        )
        .expect("register validator");
    tbl.set_validator_registry(registry);
    tbl.add_validator_binding(ValidatorBinding {
        validator_id: validator_record_id(),
        ops: insert_ops(),
        priority: 1000,
    })
    .await
    .expect("bind validator to insert");

    tbl.interner()
        .get()
        .await
        .unwrap()
        .touch_ind("name")
        .unwrap();
    tbl.interner().persist().await.unwrap();
    tbl
}

fn validator_record_id() -> shamir_types::types::record_id::RecordId {
    shamir_types::types::record_id::RecordId::system("validator")
}

fn insert_ops() -> smallvec::SmallVec<[WriteOp; 4]> {
    smallvec::smallvec![WriteOp::Insert]
}

async fn insert_one_row(tbl: &TableManager) -> Result<WriteResult, DbError> {
    let interner = tbl.interner().get().await.unwrap();
    let scope = Scope(
        ["name"]
            .iter()
            .filter_map(|n| interner.get_ind(*n).map(|k| ((*n).to_string(), k.id())))
            .collect(),
    );
    let op = write::insert("t")
        .rows([write::doc().set("name", "v1").unwrap()])
        .build(&scope)
        .unwrap();
    let mut tx = TxContext::new(TxId::new(7), 0, u64::MAX, IsolationLevel::Snapshot);
    tbl.execute_insert_tx(
        &op,
        &mut tx,
        true,
        None,
        &shamir_types::access::Actor::System,
        0,
    )
    .await
}

/// The lane point: the busy code must survive `validator_failure_to_db_error`.
/// Red-reason: NAMED CONTROL — the conversion at
/// `write_helpers.rs:47-50` already maps `ValidatorFailure::Busy` to
/// `DbError::ServerBusy`; this test pins that behaviour against regression
/// (a collapse into `ValidatorRejected`/`Validation` fails the assertion).
#[tokio::test]
async fn a_full_invocation_pool_surfaces_the_busy_code_through_a_real_insert() {
    let tbl =
        table_with_validator(Arc::new(PoolStub { busy: true }), "validator-busy-insert").await;
    let err = insert_one_row(&tbl)
        .await
        .expect_err("a saturated invocation pool must refuse the write");
    assert_eq!(
        err.code(),
        Some("server_busy"),
        "the busy code must survive the ValidatorFailure → DbError conversion, got {err:?}"
    );
    assert!(
        matches!(err, DbError::ServerBusy(_)),
        "the error kind must be ServerBusy, got {err:?}"
    );
}

/// Neighbouring path that must not change: a healthy guest (free pool)
/// lets the same real insert through.
#[tokio::test]
async fn a_free_invocation_pool_lets_the_same_insert_through() {
    let tbl =
        table_with_validator(Arc::new(PoolStub { busy: false }), "validator-free-insert").await;
    let result = insert_one_row(&tbl)
        .await
        .expect("a free invocation pool must not refuse the write");
    assert_eq!(result.affected, 1);
}

/// Neighbouring path that must not change: a NON-pool invocation failure
/// (the bridge's plain `Validation` sentinel) maps to a validator error,
/// NOT to `server_busy` — the busy mapping is discriminating, not a catch-all.
#[tokio::test]
async fn a_non_pool_invocation_failure_is_not_reported_as_busy() {
    struct ComputeStub;

    #[async_trait]
    impl ShamirFunction for ComputeStub {
        async fn call(
            &self,
            _ctx: &FnCtx,
            _batch: &FnBatch,
            _params: &Params,
        ) -> FnResult<QueryValue> {
            Err(FunctionError::Compute("guest blew up".to_string()))
        }
    }

    let domain = RepoWriteDomain::new("validator-compute-insert");
    let data: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let info: Arc<dyn Store> = Arc::new(InMemoryStore::new());
    let mut tbl = TableManager::create_with_domain(
        "validator-compute-insert".to_string(),
        Arc::clone(&data),
        Arc::clone(&info),
        Arc::clone(&domain),
    )
    .await
    .expect("table manager with write domain");
    let id = validator_record_id();
    let registry = Arc::new(ValidatorRegistry::new());
    registry
        .register(
            id,
            "v",
            Arc::new(WasmRecordValidator::new(Arc::new(ComputeStub))),
        )
        .expect("register validator");
    tbl.set_validator_registry(registry);
    tbl.add_validator_binding(ValidatorBinding {
        validator_id: id,
        ops: insert_ops(),
        priority: 1000,
    })
    .await
    .expect("bind validator to insert");
    tbl.interner()
        .get()
        .await
        .unwrap()
        .touch_ind("name")
        .unwrap();
    tbl.interner().persist().await.unwrap();

    let err = insert_one_row(&tbl)
        .await
        .expect_err("a broken guest must refuse the write");
    assert_ne!(
        err.code(),
        Some("server_busy"),
        "a non-pool invocation failure must not surface the busy code, got {err:?}"
    );
}
