//! Executor abstraction traits for the batch query engine.
//!
//! These traits are the thin contracts that decouple `QueryRunner`
//! (and the free `execute_batch*` functions) from the concrete
//! implementations that live in `shamir-db` / `shamir-server`.
//! The table-side [`TableResolver`] contract lives in
//! `table::support::table_resolver` and is re-exported here.

use crate::query::batch::authorized::registration_changed;
use crate::query::batch::{BatchError, BatchOp, CallInputs};
use crate::query::read::QueryResult;
use crate::query::TableRef;
use crate::table::TableManager;
use shamir_engine_query::query::filter::read_budget::QueryMetrics;
use shamir_query_types::CallOp;
use shamir_storage::error::DbResult;
use shamir_tx::{CancelHandle, CancelState};
use shamir_types::access::Actor;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

pub use crate::table::TableResolver;

/// Repo-scoped resolution port for tx-aware batch paths.
///
/// Extends [`TableResolver`] with the one method that reaches above the
/// table layer; after the engine's crate split this port stays on the
/// batch (query) side, so its return type may follow the tx-facing
/// coordinator without dragging the table-side contract along.
#[async_trait::async_trait]
pub trait BatchResolver: TableResolver {
    /// Resolve a repository by name to its [`crate::tx::RepoCore`] — the
    /// tx-layer aggregate (gate, WAL, commit lifecycle), a cheap `Clone`.
    ///
    /// Used by tx-aware paths to obtain the per-repo coordinator.
    /// Cross-repo guard upstream guarantees `repo_name` is well-defined
    /// for transactional batches.
    async fn resolve_repo(&self, repo_name: &str) -> DbResult<crate::tx::RepoCore>;

    /// Return a resolver that pins `repo_name` to the repository instance
    /// resolved now, so a transaction (or single temporal read) resolves both
    /// its repository and its tables through that same instance.
    /// Returns `None` when already pinned or when pinning is not needed.
    fn pin_repo(&self, _repo_name: &str) -> DbResult<Option<Box<dyn BatchResolver>>> {
        Ok(None)
    }

    /// Test-only seam: called after a transactional batch opens its
    /// repository tx, with the opened transaction's id. Compiled out of
    /// production builds — tests enable the `test-util` feature to drive the
    /// rename-swap regressions.
    #[cfg(any(test, feature = "test-util"))]
    async fn transaction_opened(&self, _repo_name: &str, _tx_id: u64) {}

    /// Test-only seam: called in a non-latest temporal read after the table
    /// is resolved and before the repository is resolved for history drain.
    #[cfg(any(test, feature = "test-util"))]
    async fn before_temporal_drain(&self, _repo_name: &str) {}

    /// A resolver whose every resolution — `resolve`, `resolve_repo` and the
    /// table arms alike — answers with the instance `repo_name` resolves to
    /// NOW, for as long as the returned value lives. The transactional
    /// executor shadows its resolver with this pin right before `begin_tx`,
    /// scoping the pin to exactly one transaction (independent loop
    /// iterations included) without locks or an extra live lookup.
    /// `None` (the default) keeps per-call live resolution.
    fn pinned_for(&self, _repo_name: &str) -> Option<Pin<Box<dyn BatchResolver + '_>>> {
        None
    }

    /// `false` when `table`, resolved for `table_ref`, is not of the
    /// registration the batch was authorized against. Reads memory only.
    fn name_still_authorized(&self, _table_ref: &TableRef, _table: &TableManager) -> bool {
        true
    }

    /// Settles a name that moved: refused, unless the implementor can show the
    /// actor is authorized for `table`.
    async fn authorize_moved_name(
        &self,
        _table_ref: &TableRef,
        _table: &TableManager,
    ) -> Result<(), BatchError> {
        Err(registration_changed())
    }

    /// Optional catalogue metadata probe used to preflight table reads.
    /// `None` means the resolver cannot answer without resolving the table.
    fn table_read_exists(
        &self,
        _db_name: &str,
        _repo_name: &str,
        _table_name: &str,
    ) -> Option<bool> {
        None
    }

    /// Optional per-repository telemetry sink for query dispatch. Implementors
    /// that do not own engine metrics may keep the default no-op behavior.
    fn query_metrics(&self, _repo_name: &str) -> Option<std::sync::Arc<dyn QueryMetrics>> {
        None
    }
}

/// A request's claim that it is about to write. Once taken, a cancellation no
/// longer stops the batch: its effects cannot be rolled back.
#[derive(Clone, Default)]
pub struct CommitClaim(Option<Arc<CancelHandle>>);

impl CommitClaim {
    pub fn new(handle: Option<Arc<CancelHandle>>) -> Self {
        Self(handle)
    }

    /// `Cancelled` when the request was given up first.
    pub fn claim(&self) -> Result<(), BatchError> {
        match &self.0 {
            Some(handle) if !handle.try_commit() && handle.state() != CancelState::Committing => {
                Err(BatchError::Cancelled)
            }
            _ => Ok(()),
        }
    }

    /// The answer of `wait`, or `Cancelled` when the request is given up first.
    /// `wait` is dropped then: it must not have changed anything yet.
    pub async fn unless_given_up<T>(&self, wait: impl Future<Output = T>) -> Result<T, BatchError> {
        let Some(handle) = &self.0 else {
            return Ok(wait.await);
        };
        tokio::select! {
            biased;
            _ = handle.wait_given_up() => Err(BatchError::Cancelled),
            answer = wait => Ok(answer),
        }
    }
}

/// Trait for executing admin (DDL) operations.
#[async_trait::async_trait]
pub trait AdminExecutor: Send + Sync {
    async fn execute_admin(&self, op: &BatchOp) -> Result<QueryResult, BatchError>;

    /// [`execute_admin`](Self::execute_admin) of a writing op. An implementor
    /// that waits for a lock before its first write claims after the wait.
    async fn execute_admin_claiming(
        &self,
        op: &BatchOp,
        claim: CommitClaim,
    ) -> Result<QueryResult, BatchError> {
        claim.claim()?;
        self.execute_admin(op).await
    }
}

/// Trait for invoking stored procedures / callable getter-functions.
///
/// The engine executor does not know how to run a WASM function — that
/// lives in `shamir-db` (`ShamirDb::invoke_function_in_db_as`). This
/// trait is the thin channel that lets `QueryRunner::run` dispatch a
/// `BatchOp::Call` to the facade without a circular dependency.
///
/// Injected alongside [`AdminExecutor`] (same pattern, same lifecycle).
#[async_trait::async_trait]
pub trait FunctionInvoker: Send + Sync {
    /// Invoke a stored procedure named by `op.call` under authority of
    /// `actor`, returning the function's `QueryValue` mapped into a
    /// `QueryResult.value`. The implementor resolves `op.params` with
    /// [`CallInputs::resolve`] before the function runs.
    async fn invoke_call(
        &self,
        op: &CallOp,
        actor: &Actor,
        inputs: &CallInputs<'_>,
    ) -> Result<QueryResult, BatchError>;
}
