//! `impl ShamirDb { execute, execute_as }`.

use std::sync::Arc;

use shamir_query_types::batch::tree_visitor::BatchTreeVisitor;
use shamir_query_types::batch::{distinct_repos, BatchOp, ExecPolicy};
use shamir_tx::CancelHandle;
use shamir_types::core::own_frame::on_heap;

use crate::access::{Action, Actor, ResourcePath};
use crate::query::batch::{execute_batch, BatchError, BatchRequest, BatchResponse};
use crate::shamir_db::ports::RepoAdminObserver;

use super::super::shamir_db::ShamirDb;
use super::admin_dispatch::ShamirAdminExecutor;
use super::db_tx::tx_read_quarantine_refusal_for_request;
use super::function_invoker::ShamirFunctionInvoker;
use super::quarantine_cache::QuarantineSnapshot;
use super::scope_pin::{NamePins, PinnedRepos};
use super::table_resolver::DbTableResolver;

/// Per-request admin execution options (S8): the server-owned resource
/// policy, the optional repo-durability observer and the optional cancellation
/// handle travel as ONE small immutable value, so the network entry points
/// stay within the argument budget.
pub struct AdminExecOptions {
    /// The server-owned resource policy.
    pub policy: ExecPolicy,
    /// Successful-repo-durability observer (audit).
    pub repo_admin_observer: Option<Arc<dyn RepoAdminObserver>>,
    /// Disconnect/cancellation handle.
    pub cancel: Option<Arc<CancelHandle>>,
}

impl ShamirDb {
    /// Execute a batch request against a specific database.
    pub async fn execute(
        &self,
        db_name: &str,
        request: &BatchRequest,
    ) -> Result<BatchResponse, BatchError> {
        self.execute_as(Actor::System, db_name, request).await
    }

    /// Execute a batch request with an explicit [`Actor`] for access control.
    ///
    /// This is the principal-aware entry point called by the server with the
    /// authenticated session's actor. The convenience [`execute`] delegates
    /// here with `Actor::System` (admin bypass) for backward compatibility.
    ///
    /// Authorization (DB visibility + every op's `required_access`,
    /// recursively through nested `Batch`/`ForEach` bodies — see
    /// `Authorized::authorize`'s doc) now happens INSIDE the type-level
    /// seam (#1199): `self` is passed as the [`crate::query::batch::AccessGate`],
    /// and `execute_batch` structurally cannot run without the resulting
    /// [`Authorized`] token.
    pub async fn execute_as(
        &self,
        actor: Actor,
        db_name: &str,
        request: &BatchRequest,
    ) -> Result<BatchResponse, BatchError> {
        self.execute_with_policy(actor, db_name, request, ExecPolicy::EMBEDDED)
            .await
    }

    /// Execute with an authenticated actor and a server-owned resource policy.
    pub async fn execute_with_policy(
        &self,
        actor: Actor,
        db_name: &str,
        request: &BatchRequest,
        policy: ExecPolicy,
    ) -> Result<BatchResponse, BatchError> {
        self.execute_with_policy_and_repo_observer(actor, db_name, request, policy, None)
            .await
    }

    /// Execute under a server-owned policy and observe successful repo durability changes.
    /// Each successful ALTER calls the observer synchronously after persistence and live swap.
    pub async fn execute_with_policy_and_repo_observer(
        &self,
        actor: Actor,
        db_name: &str,
        request: &BatchRequest,
        policy: ExecPolicy,
        repo_admin_observer: Option<std::sync::Arc<dyn RepoAdminObserver>>,
    ) -> Result<BatchResponse, BatchError> {
        on_heap(|| {
            self.execute_with_policy_and_repo_observer_and_cancel(
                actor,
                db_name,
                request,
                policy,
                repo_admin_observer,
                None,
            )
        })
        .await
    }

    /// Execute with a resource policy, optional observer and optional cancellation.
    pub async fn execute_with_policy_and_repo_observer_and_cancel(
        &self,
        actor: Actor,
        db_name: &str,
        request: &BatchRequest,
        policy: ExecPolicy,
        repo_admin_observer: Option<Arc<dyn RepoAdminObserver>>,
        cancel: Option<Arc<CancelHandle>>,
    ) -> Result<BatchResponse, BatchError> {
        let options = AdminExecOptions {
            policy,
            repo_admin_observer,
            cancel,
        };
        on_heap(|| self.execute_with_admin_options(actor, db_name, request, options)).await
    }

    /// Execute with per-request [`AdminExecOptions`] (the network entry).
    pub async fn execute_with_admin_options(
        &self,
        actor: Actor,
        db_name: &str,
        request: &BatchRequest,
        options: AdminExecOptions,
    ) -> Result<BatchResponse, BatchError> {
        // The declared dictionaries are checked and pinned before anything
        // else runs: every later resolution stays on these instances.
        let pinned = PinnedRepos::bind(self.get_db(db_name).as_ref(), &request.scopes)?;
        let mut names = NamePins::new(self, &actor, db_name, &pinned, request);
        let observe = |path: &ResourcePath, action: Action| names.capture(path, action);
        let auth = self
            .authorize_batch_observed(request, actor, db_name, &observe)
            .await?;
        log::debug!("batch rights checked after authorization");
        let auth = auth
            .with_policy(options.policy)
            .with_cancel_handle(options.cancel);
        // S5c-X PR8b: ordinary READS of a quarantined (`resync_required`)
        // repo fail closed. Fast path is one `Relaxed` load (empty cache ⇒
        // no ops are touched, no allocation). Writes and admin ops are NOT
        // gated — status/DESCRIBE stay readable by design.
        //
        // The gate is a single call to the shared SYNCHRONOUS helper
        // (`tx_read_quarantine_refusal_for_request` in `db_tx.rs` — no
        // `.await` inside). Keeping the whole-query-tree walk OUT of this
        // async fn body is what matters for stack safety: any code inlined
        // here becomes fields of this fn's generated `Future` state machine,
        // and under nested `Batch`/`ForEach` recursion that future is held
        // on the stack once per recursion level (Round-12 Windows overflow).
        // The sync helper's locals live in its own plain stack frame and the
        // returned `Option<BatchError>` is dropped before `execute_batch`.
        if let Some(err) = tx_read_quarantine_refusal_for_request(self, db_name, request) {
            return Err(err);
        }

        // R1c §4.3: while an application-schema migration holds the database
        // maintenance fence, any batch containing a write, a DDL op, or a
        // stored-procedure call is refused (`schema_migration_in_progress`);
        // reads and the ApplicationSchema ops themselves pass. One-line sync
        // call — same stack-safety shape as the quarantine gate above.
        if let Some(err) =
            crate::shamir_db::execute::admin_db_schema_migration::maintenance_fence_refusal(
                self, db_name, request,
            )
        {
            return Err(err);
        }

        let db = self.get_db(db_name).ok_or_else(|| BatchError::QueryError {
            alias: String::new(),
            message: format!("Database '{}' not found", db_name),
            code: Some("unknown_db".to_string()),
        })?;
        // #2877: a transactional batch executes its root AND every nested
        // body inside one tx, so each distinct repo they target is pinned to
        // the instance resolved HERE, before any table lookup can observe a
        // rename or name reuse. A nontransactional request keeps the live
        // resolution path for its own ops (and their DDL semantics), but a
        // nested own-tx body (`BatchOp::Batch` / `BatchOp::ForEach` with
        // `transactional: true`) opens its OWN repository transaction — pin
        // exactly the repos those bodies target. A missing name is refused,
        // never silently deferred to a later live lookup.
        let pinned = if request.transactional {
            let pinned = pinned.extend_repos(&db, distinct_repos(&request.queries))?;
            names.bind_repos(pinned.clone());
            pinned
        } else {
            let mut tx_body_repos = Vec::new();
            for visit in BatchTreeVisitor::new(&request.queries) {
                match &visit.entry.op {
                    BatchOp::ForEach(fe) if fe.batch.transactional => {
                        tx_body_repos.extend(distinct_repos(&fe.batch.queries))
                    }
                    BatchOp::Batch(sub) if sub.batch.transactional => {
                        tx_body_repos.extend(distinct_repos(&sub.batch.queries))
                    }
                    _ => {}
                }
            }
            if tx_body_repos.is_empty() {
                pinned
            } else {
                let pinned = pinned.extend_repos(&db, tx_body_repos)?;
                names.bind_repos(pinned.clone());
                pinned
            }
        };
        let resolver = DbTableResolver {
            db: db.clone(),
            validators: self.validators().clone(),
            pinned: pinned.clone(),
            names,
        };
        let admin = ShamirAdminExecutor {
            shamir: self.clone(),
            db_name: db_name.to_string(),
            actor: auth.actor().clone(),
            repo_admin_observer: options.repo_admin_observer,
            pinned: pinned.clone(),
            claim: Default::default(),
        };

        let invoker = ShamirFunctionInvoker {
            shamir: self.clone(),
            db_name: db_name.to_string(),
            pinned,
            policy: auth.policy().clone(),
        };
        let response =
            on_heap(|| execute_batch(auth, &resolver, Some(&admin), Some(&invoker))).await?;

        Ok(response)
    }
}

/// Walk the whole query tree (nested `Batch`/`ForEach` bodies included —
/// mirroring the authorization walk) and return the first READ op whose
/// target repo is quarantined, as `(alias, repo, reason)`. Only data reads
/// (`BatchOp::Read` — the `Action::Read`-classified variant) are checked;
/// writes and admin/status/DESCRIBE ops pass through. Shared by the batch
/// (above) and the interactive-tx gate in `db_tx.rs`.
#[inline(never)]
pub(crate) fn quarantined_read_hit(
    db_name: &str,
    request: &BatchRequest,
    snapshot: &QuarantineSnapshot,
) -> Option<(String, String, String)> {
    for visit in BatchTreeVisitor::new(&request.queries) {
        let BatchOp::Read(query) = &visit.entry.op else {
            continue;
        };
        let repo = &query.from.repo;
        if let Some(reason) = snapshot
            .entries
            .get(db_name)
            .and_then(|repos| repos.get(repo))
        {
            return Some((visit.op.0.to_string(), repo.clone(), reason.to_string()));
        }
    }
    None
}
