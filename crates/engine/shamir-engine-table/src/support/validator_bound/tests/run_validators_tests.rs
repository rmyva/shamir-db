//! Unit tests for `TableManager::run_validators` (S3).
//!
//! Tests the priority ordering, stop-the-loop, collect-all, missing id
//! (fail-closed), and empty bindings fast-path using stub validators.

use crate::table_manager::TableManager;
use async_trait::async_trait;
use shamir_engine_validator::validator::{
    RecordFields, RecordValidator, Validation, ValidatorBinding, ValidatorCtx, ValidatorFailure,
    ValidatorRegistry, WriteOp,
};
use shamir_query_types::wire::WireFaultCode;
use shamir_storage::storage_in_memory::InMemoryStore;
use shamir_types::access::Actor;
use shamir_types::types::record_id::RecordId;
use smallvec::smallvec;
use std::sync::Arc;

// ── Stub validators ─────────────────────────────────────────────────────

/// A validator that always accepts.
struct AcceptValidator;

#[async_trait]
impl RecordValidator for AcceptValidator {
    async fn validate(
        &self,
        _new: Option<&dyn RecordFields>,
        _old: Option<&dyn RecordFields>,
        _ctx: &ValidatorCtx<'_>,
    ) -> Validation {
        Validation::accept()
    }
}

/// A validator that returns a single record-level error with the given
/// typed fault code.
struct RejectValidator {
    code: WireFaultCode,
}

#[async_trait]
impl RecordValidator for RejectValidator {
    async fn validate(
        &self,
        _new: Option<&dyn RecordFields>,
        _old: Option<&dyn RecordFields>,
        _ctx: &ValidatorCtx<'_>,
    ) -> Validation {
        let mut v = Validation::default();
        v.error(self.code);
        v
    }
}

/// A validator that returns an error + `stop: true`.
struct StopValidator {
    code: WireFaultCode,
}

#[async_trait]
impl RecordValidator for StopValidator {
    async fn validate(
        &self,
        _new: Option<&dyn RecordFields>,
        _old: Option<&dyn RecordFields>,
        _ctx: &ValidatorCtx<'_>,
    ) -> Validation {
        let mut v = Validation::default();
        v.error(self.code);
        v.stop();
        v
    }
}

/// A validator that reproduces the WASM bridge's sentinel-marked
/// invocation-failure shape: exactly one stop-flagged fault stamped with
/// `INVOCATION_FAULT_REPO` and no path, on an invocation code.
struct TrapValidator;

#[async_trait]
impl RecordValidator for TrapValidator {
    async fn validate(
        &self,
        _new: Option<&dyn RecordFields>,
        _old: Option<&dyn RecordFields>,
        _ctx: &ValidatorCtx<'_>,
    ) -> Validation {
        let mut v = Validation::default();
        let mut fault = shamir_query_types::wire::WireFault::code(WireFaultCode::Validation);
        fault.repo =
            Some(shamir_engine_validator::validator::wasm_record_validator::INVOCATION_FAULT_REPO);
        v.errors
            .push(shamir_query_types::validator::ValidationError(fault));
        v.stop = true;
        v
    }
}

/// The bridge's shape for a validator that got no place in the pool.
struct BusyValidator;

#[async_trait]
impl RecordValidator for BusyValidator {
    async fn validate(
        &self,
        _new: Option<&dyn RecordFields>,
        _old: Option<&dyn RecordFields>,
        _ctx: &ValidatorCtx<'_>,
    ) -> Validation {
        let mut v = Validation::default();
        let mut fault = shamir_query_types::wire::WireFault::code(WireFaultCode::ServerBusy);
        fault.repo =
            Some(shamir_engine_validator::validator::wasm_record_validator::INVOCATION_FAULT_REPO);
        v.errors
            .push(shamir_query_types::validator::ValidationError(fault));
        v.stop = true;
        v
    }
}

// ── Helpers ─────────────────────────────────────────────────────────────

/// Build a minimal `TableManager` with a `ValidatorRegistry` and the
/// given bindings pre-loaded.
async fn build_table_with_validators(
    bindings: Vec<ValidatorBinding>,
    registry: Arc<ValidatorRegistry>,
) -> crate::TableManager {
    let data_store: Arc<dyn shamir_storage::types::Store> = Arc::new(InMemoryStore::new());
    let info_store: Arc<dyn shamir_storage::types::Store> = Arc::new(InMemoryStore::new());

    // Persist bindings in the info-twin so TableManager loads them.
    super::super::persistence::save_validators_metadata(&bindings, &info_store)
        .await
        .unwrap();

    let mut tm = TableManager::create("test_table".to_string(), data_store, info_store)
        .await
        .unwrap();
    tm.set_validator_registry(registry);
    tm
}

// ── Tests ───────────────────────────────────────────────────────────────

/// Empty bindings (no validators) → `Ok(())`.
#[tokio::test]
async fn no_bindings_returns_ok() {
    let reg = Arc::new(ValidatorRegistry::new());
    let tm = build_table_with_validators(vec![], reg).await;

    let result = tm
        .run_validators_qv(
            WriteOp::Insert,
            None,
            None,
            &Actor::System,
            None,
            super::super::validator_db::ValidatorFkCtx {
                repo: 0,
                ..Default::default()
            },
        )
        .await;
    assert!(result.is_ok());
}

/// No bindings matching the op → `Ok(())`.
#[tokio::test]
async fn no_matching_op_returns_ok() {
    let reg = Arc::new(ValidatorRegistry::new());
    let id = RecordId::system("val_a");
    reg.register(
        id,
        "val_a",
        Arc::new(RejectValidator {
            code: WireFaultCode::Validation,
        }) as Arc<dyn RecordValidator>,
    )
    .unwrap();

    let bindings = vec![ValidatorBinding {
        validator_id: id,
        ops: smallvec![WriteOp::Delete], // not Insert
        priority: 1000,
    }];
    let tm = build_table_with_validators(bindings, reg).await;

    let result = tm
        .run_validators_qv(
            WriteOp::Insert,
            None,
            None,
            &Actor::System,
            None,
            super::super::validator_db::ValidatorFkCtx {
                repo: 0,
                ..Default::default()
            },
        )
        .await;
    assert!(result.is_ok());
}

/// An accepting validator → `Ok(())`.
#[tokio::test]
async fn accept_validator_returns_ok() {
    let reg = Arc::new(ValidatorRegistry::new());
    let id = RecordId::system("val_accept");
    reg.register(
        id,
        "val_accept",
        Arc::new(AcceptValidator) as Arc<dyn RecordValidator>,
    )
    .unwrap();

    let bindings = vec![ValidatorBinding {
        validator_id: id,
        ops: smallvec![WriteOp::Insert],
        priority: 1000,
    }];
    let tm = build_table_with_validators(bindings, reg).await;

    let result = tm
        .run_validators_qv(
            WriteOp::Insert,
            None,
            None,
            &Actor::System,
            None,
            super::super::validator_db::ValidatorFkCtx {
                repo: 0,
                ..Default::default()
            },
        )
        .await;
    assert!(result.is_ok());
}

/// A rejecting validator → `Err(Failed(...))`.
#[tokio::test]
async fn reject_validator_returns_failed() {
    let reg = Arc::new(ValidatorRegistry::new());
    let id = RecordId::system("val_reject");
    reg.register(
        id,
        "val_reject",
        Arc::new(RejectValidator {
            code: WireFaultCode::Validation,
        }) as Arc<dyn RecordValidator>,
    )
    .unwrap();

    let bindings = vec![ValidatorBinding {
        validator_id: id,
        ops: smallvec![WriteOp::Insert],
        priority: 1000,
    }];
    let tm = build_table_with_validators(bindings, reg).await;

    let result = tm
        .run_validators_qv(
            WriteOp::Insert,
            None,
            None,
            &Actor::System,
            None,
            super::super::validator_db::ValidatorFkCtx {
                repo: 0,
                ..Default::default()
            },
        )
        .await;
    match result {
        Err(ValidatorFailure::Failed(errors)) => {
            assert_eq!(errors.len(), 1);
            assert_eq!(errors[0].0.code, WireFaultCode::Validation);
        }
        other => panic!("expected Failed, got: {other:?}"),
    }
}

/// Priority order: lower priority fires first. Both reject — errors
/// from both are collected.
#[tokio::test]
async fn priority_order_and_collect_all() {
    let reg = Arc::new(ValidatorRegistry::new());

    let id_a = RecordId::system("val_a");
    let id_b = RecordId::system("val_b");

    reg.register(
        id_a,
        "val_a",
        Arc::new(RejectValidator {
            code: WireFaultCode::FkViolation,
        }) as Arc<dyn RecordValidator>,
    )
    .unwrap();
    reg.register(
        id_b,
        "val_b",
        Arc::new(RejectValidator {
            code: WireFaultCode::UniqueViolation,
        }) as Arc<dyn RecordValidator>,
    )
    .unwrap();

    // val_b has lower priority (1000) → fires first; val_a has 2000.
    let bindings = vec![
        ValidatorBinding {
            validator_id: id_a,
            ops: smallvec![WriteOp::Insert],
            priority: 2000,
        },
        ValidatorBinding {
            validator_id: id_b,
            ops: smallvec![WriteOp::Insert],
            priority: 1000,
        },
    ];
    let tm = build_table_with_validators(bindings, reg).await;

    let result = tm
        .run_validators_qv(
            WriteOp::Insert,
            None,
            None,
            &Actor::System,
            None,
            super::super::validator_db::ValidatorFkCtx {
                repo: 0,
                ..Default::default()
            },
        )
        .await;
    match result {
        Err(ValidatorFailure::Failed(errors)) => {
            assert_eq!(errors.len(), 2, "both validators should contribute errors");
            // Priority 1000 (val_b) fires first.
            assert_eq!(errors[0].0.code, WireFaultCode::UniqueViolation);
            assert_eq!(errors[1].0.code, WireFaultCode::FkViolation);
        }
        other => panic!("expected Failed with 2 errors, got: {other:?}"),
    }
}

/// `stop: true` halts remaining validators; the stopping validator's
/// own errors are still reported.
#[tokio::test]
async fn stop_halts_remaining_validators() {
    let reg = Arc::new(ValidatorRegistry::new());

    let id_stop = RecordId::system("val_stop");
    let id_after = RecordId::system("val_after");

    reg.register(
        id_stop,
        "val_stop",
        Arc::new(StopValidator {
            code: WireFaultCode::UniqueViolation,
        }) as Arc<dyn RecordValidator>,
    )
    .unwrap();
    reg.register(
        id_after,
        "val_after",
        Arc::new(RejectValidator {
            code: WireFaultCode::FkViolation,
        }) as Arc<dyn RecordValidator>,
    )
    .unwrap();

    let bindings = vec![
        ValidatorBinding {
            validator_id: id_stop,
            ops: smallvec![WriteOp::Insert],
            priority: 1000, // fires first
        },
        ValidatorBinding {
            validator_id: id_after,
            ops: smallvec![WriteOp::Insert],
            priority: 2000, // would fire second, but skipped by stop
        },
    ];
    let tm = build_table_with_validators(bindings, reg).await;

    let result = tm
        .run_validators_qv(
            WriteOp::Insert,
            None,
            None,
            &Actor::System,
            None,
            super::super::validator_db::ValidatorFkCtx {
                repo: 0,
                ..Default::default()
            },
        )
        .await;
    match result {
        Err(ValidatorFailure::Failed(errors)) => {
            assert_eq!(errors.len(), 1, "only the stop-validator's error");
            assert_eq!(errors[0].0.code, WireFaultCode::UniqueViolation);
        }
        other => panic!("expected Failed with 1 error, got: {other:?}"),
    }
}

/// Missing validator id → `Err(Missing { id })`.
#[tokio::test]
async fn missing_validator_fails_closed() {
    let reg = Arc::new(ValidatorRegistry::new());

    let missing_id = RecordId::system("nonexistent");

    let bindings = vec![ValidatorBinding {
        validator_id: missing_id,
        ops: smallvec![WriteOp::Insert],
        priority: 1000,
    }];
    let tm = build_table_with_validators(bindings, reg).await;

    let result = tm
        .run_validators_qv(
            WriteOp::Insert,
            None,
            None,
            &Actor::System,
            None,
            super::super::validator_db::ValidatorFkCtx {
                repo: 0,
                ..Default::default()
            },
        )
        .await;
    match result {
        Err(ValidatorFailure::Missing { id }) => {
            assert_eq!(id, missing_id);
        }
        other => panic!("expected Missing, got: {other:?}"),
    }
}

/// Invocation failure (trap) → `Err(Invocation { ... })`.
#[tokio::test]
async fn trap_validator_fails_closed() {
    let reg = Arc::new(ValidatorRegistry::new());
    let id = RecordId::system("val_trap");
    reg.register(
        id,
        "val_trap",
        Arc::new(TrapValidator) as Arc<dyn RecordValidator>,
    )
    .unwrap();

    let bindings = vec![ValidatorBinding {
        validator_id: id,
        ops: smallvec![WriteOp::Insert],
        priority: 1000,
    }];
    let tm = build_table_with_validators(bindings, reg).await;

    let result = tm
        .run_validators_qv(
            WriteOp::Insert,
            None,
            None,
            &Actor::System,
            None,
            super::super::validator_db::ValidatorFkCtx {
                repo: 0,
                ..Default::default()
            },
        )
        .await;
    match result {
        Err(ValidatorFailure::Invocation { id: err_id, .. }) => {
            assert_eq!(err_id, id);
        }
        other => panic!("expected Invocation, got: {other:?}"),
    }
}

/// A full pool is "busy", not an invalid validator or a rejected record.
#[tokio::test]
async fn busy_validator_is_not_reported_as_invalid() {
    let reg = Arc::new(ValidatorRegistry::new());
    let id = RecordId::system("val_busy");
    reg.register(
        id,
        "val_busy",
        Arc::new(BusyValidator) as Arc<dyn RecordValidator>,
    )
    .unwrap();

    let bindings = vec![ValidatorBinding {
        validator_id: id,
        ops: smallvec![WriteOp::Insert],
        priority: 1000,
    }];
    let tm = build_table_with_validators(bindings, reg).await;

    let result = tm
        .run_validators_qv(
            WriteOp::Insert,
            None,
            None,
            &Actor::System,
            None,
            super::super::validator_db::ValidatorFkCtx {
                repo: 0,
                ..Default::default()
            },
        )
        .await;
    assert!(
        matches!(result, Err(ValidatorFailure::Busy { id: busy }) if busy == id),
        "got: {result:?}"
    );
}

/// No registry set (None) → `Ok(())` regardless of bindings.
#[tokio::test]
async fn no_registry_returns_ok() {
    let data_store: Arc<dyn shamir_storage::types::Store> = Arc::new(InMemoryStore::new());
    let info_store: Arc<dyn shamir_storage::types::Store> = Arc::new(InMemoryStore::new());

    // Persist a binding (which would normally trigger a validator lookup).
    let bindings = vec![ValidatorBinding {
        validator_id: RecordId::system("whatever"),
        ops: smallvec![WriteOp::Insert],
        priority: 1000,
    }];
    super::super::persistence::save_validators_metadata(&bindings, &info_store)
        .await
        .unwrap();

    // Create without setting validator_registry — it stays None.
    let tm = TableManager::create("test_no_reg".to_string(), data_store, info_store)
        .await
        .unwrap();

    let result = tm
        .run_validators_qv(
            WriteOp::Insert,
            None,
            None,
            &Actor::System,
            None,
            super::super::validator_db::ValidatorFkCtx {
                repo: 0,
                ..Default::default()
            },
        )
        .await;
    assert!(result.is_ok(), "no registry = validators disabled");
}
