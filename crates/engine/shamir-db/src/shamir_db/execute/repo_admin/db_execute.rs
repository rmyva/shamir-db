//! `impl ShamirDb { execute, execute_as }`.

use std::sync::Arc;

use shamir_query_types::batch::tree_visitor::BatchTreeVisitor;
use shamir_query_types::batch::{BatchOp, ExecPolicy};
use shamir_tx::CancelHandle;

use crate::access::Actor;
use crate::query::batch::{execute_batch, BatchError, BatchRequest, BatchResponse};
use crate::shamir_db::ports::RepoAdminObserver;

use super::super::shamir_db::ShamirDb;
use super::admin_dispatch::ShamirAdminExecutor;
use super::db_tx::tx_read_quarantine_refusal_for_request;
use super::function_invoker::ShamirFunctionInvoker;
use super::quarantine_cache::QuarantineSnapshot;
use super::table_resolver::DbTableResolver;

/// Per-request admin execution options (S8): the server-owned resource
/// policy, the optional repo-durability observer, the optional cancellation
/// handle and the immutable admin reply-codec selection travel as ONE small
/// immutable value, so the network entry points stay within the argument
/// budget; the embedded chain builds it with the Named codec.
pub struct AdminExecOptions {
    /// The server-owned resource policy.
    pub policy: ExecPolicy,
    /// Successful-repo-durability observer (audit).
    pub repo_admin_observer: Option<Arc<dyn RepoAdminObserver>>,
    /// Disconnect/cancellation handle.
    pub cancel: Option<Arc<CancelHandle>>,
    /// The immutable admin reply-codec selection (Named is the historical
    /// byte-for-byte behaviour; Numeric makes ONLY the authorized
    /// `replication_status` arm emit the typed reply-record ID 8).
    pub admin_codec: crate::AdminReplyCodec,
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
        Box::pin(self.execute_with_policy_and_repo_observer_and_cancel(
            actor,
            db_name,
            request,
            policy,
            repo_admin_observer,
            None,
        ))
        .await
    }

    /// Execute with a resource policy, optional observer and optional cancellation.
    ///
    /// Public embedded default: the admin reply codec stays [`AdminReplyCodec::Named`] —
    /// the historical Direct-record behaviour, byte-for-byte. The numeric
    /// (reply-record ID 8) selection rides the `*_and_codec` entry below.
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
            admin_codec: crate::AdminReplyCodec::Named,
        };
        // Box::pin keeps this rarely-taken delegation out of the caller's
        // future (Round-12 Windows stack discipline, unchanged shape).
        Box::pin(self.execute_with_admin_options(actor, db_name, request, options)).await
    }

    /// Execute with the ADDITIVE admin reply-codec selection (S8, network
    /// entry): the per-request [`AdminExecOptions`] carry the policy, the
    /// observer, the cancellation handle and the immutable
    /// [`AdminReplyCodec`]. `Named` (the default of every other entry
    /// point) is byte-identical to the historical behaviour; `Numeric`
    /// makes ONLY the authorized `replication_status` arm emit the typed
    /// reply-record ID 8.
    pub async fn execute_with_admin_options(
        &self,
        actor: Actor,
        db_name: &str,
        request: &BatchRequest,
        options: AdminExecOptions,
    ) -> Result<BatchResponse, BatchError> {
        let auth = self
            .authorize_batch(request, actor, db_name)
            .await?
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
            code: None,
        })?;

        let resolver = DbTableResolver {
            db: db.clone(),
            validators: self.validators().clone(),
        };
        let admin = ShamirAdminExecutor {
            shamir: self.clone(),
            db_name: db_name.to_string(),
            actor: auth.actor().clone(),
            repo_admin_observer: options.repo_admin_observer,
        };

        let invoker = ShamirFunctionInvoker {
            shamir: self.clone(),
            db_name: db_name.to_string(),
        };
        let response = match options.admin_codec {
            crate::AdminReplyCodec::Named => {
                execute_batch(auth, &resolver, Some(&admin), Some(&invoker)).await?
            }
            crate::AdminReplyCodec::Numeric => {
                let wrapped = super::admin_replication::StatusCodecAdminExecutor::new(
                    admin,
                    options.admin_codec,
                );
                execute_batch(auth, &resolver, Some(&wrapped), Some(&invoker)).await?
            }
        };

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
