//! `AdminExecutor` trait impl + thin `execute_admin` dispatcher.

use std::future::Future;
use std::pin::Pin;

use crate::access::{Action, Actor, ResourcePath};
use crate::engine::repo::RepoInstance;
use crate::query::batch::{AdminExecutor, BatchError, BatchOp, CommitClaim};
use crate::query::read::QueryResult;
use crate::shamir_db::ports::RepoAdminObserver;
use crate::types::common::TMap;
use crate::types::value::QueryValue;
use shamir_query_types::admin::{AlterRepoOp, ResourceRef};
use shamir_query_types::read::receipts::{
    BackupProgress, BackupReceiptDto, BackupRepoProgress, BackupSchedule, BackupScheduleLastRun,
    BackupScheduleRuns, CancelBackupReceipt, StartBackupReceipt, StatusBackupReceipt,
    TypedReplyDto,
};
use shamir_types::core::own_frame::on_heap;

use super::super::shamir_db::{ShamirDb, ValidatorTargetAdmission, SYSTEM_DB_NAME};
use super::admin_db_schema_migration::SchemaMigrationLifecycleGuard;
use super::helpers::admin_typed_result;
use super::scope_pin::PinnedRepos;

/// Names an explicit database mutation (including the namespace slot for
/// CREATE), not a read, global object's reference or rename destination.
pub(super) fn explicit_migration_target(op: &BatchOp) -> Option<&str> {
    let resource = match op {
        BatchOp::CreateDb(op) => return Some(&op.create_db),
        BatchOp::DropDb(op) => return Some(&op.drop_db),
        BatchOp::RenameDb(op) => return Some(&op.rename_db),
        BatchOp::BindValidator(op) => return Some(&op.db),
        BatchOp::UnbindValidator(op) => return Some(&op.db),
        BatchOp::Chmod(op) => &op.chmod,
        BatchOp::Chown(op) => &op.chown,
        BatchOp::Chgrp(op) => &op.chgrp,
        _ => return None,
    };
    resource_migration_target(resource)
}

pub(super) fn resource_migration_target(resource: &ResourceRef) -> Option<&str> {
    match resource {
        ResourceRef::Database { database: db }
        | ResourceRef::Store { store: [db, _] }
        | ResourceRef::Table { table: [db, ..] } => Some(db),
        _ => None,
    }
}

/// AdminExecutor that operates on ShamirDb.
#[derive(Clone)]
pub(super) struct ShamirAdminExecutor {
    pub(super) shamir: ShamirDb,
    pub(super) db_name: String,
    pub(super) actor: Actor,
    pub(super) repo_admin_observer: Option<std::sync::Arc<dyn RepoAdminObserver>>,
    /// The request's declared dictionaries, for DDL that carries field ids.
    pub(super) pinned: PinnedRepos,
    /// Taken by a rename or drop once it holds its locks: until then a request
    /// its client gave up is not carried out.
    pub(super) claim: CommitClaim,
}

/// The ops whose handler waits for the control lock and takes `claim` itself.
fn claims_after_its_locks(op: &BatchOp) -> bool {
    matches!(
        op,
        BatchOp::DropDb(_)
            | BatchOp::DropRepo(_)
            | BatchOp::DropTable(_)
            | BatchOp::RenameDb(_)
            | BatchOp::RenameRepo(_)
            | BatchOp::RenameTable(_)
    )
}

#[async_trait::async_trait]
impl AdminExecutor for ShamirAdminExecutor {
    async fn execute_admin_claiming(
        &self,
        op: &BatchOp,
        claim: CommitClaim,
    ) -> Result<QueryResult, BatchError> {
        if !claims_after_its_locks(op) {
            claim.claim()?;
            return self.execute_admin(op).await;
        }
        let mut executor = self.clone();
        executor.claim = claim;
        executor.execute_admin(op).await
    }

    async fn execute_admin(&self, op: &BatchOp) -> Result<QueryResult, BatchError> {
        let err = |msg: String| BatchError::QueryError {
            alias: String::new(),
            message: msg,
            code: None,
        };

        // `on_heap` per arm: the arm futures must not share this poll frame.
        match op {
            BatchOp::CreateDb(_)
            | BatchOp::DropDb(_)
            | BatchOp::RenameDb(_)
            | BatchOp::BindValidator(_)
            | BatchOp::UnbindValidator(_)
            | BatchOp::ListValidators(_)
            | BatchOp::Chmod(_)
            | BatchOp::Chown(_)
            | BatchOp::Chgrp(_)
            | BatchOp::AccessTree(_) => self.dispatch_target_admin(op).await,
            // ── DB / Repo ──────────────────────────────────────────────
            BatchOp::CreateRepo(op) => on_heap(|| self.handle_create_repo(op)).await,
            BatchOp::DropRepo(op) => on_heap(|| self.handle_drop_repo(op)).await,
            BatchOp::RenameRepo(op) => on_heap(|| self.handle_rename_repo(op)).await,
            // S5c-X Round-11 (item 5): routed through `dispatch_alter_repo`
            // so the durability-swap arm's await state stays out of
            // `execute_admin`'s own future (nested-Batch Windows stack
            // overflow; same mechanism as the Round-14 replication fix).
            BatchOp::AlterRepo(op) => Self::dispatch_alter_repo(self, op).await,
            BatchOp::DescribeRepo(op) => on_heap(|| self.handle_describe_repo(op)).await,

            // ── Table / Index ──────────────────────────────────────────
            BatchOp::CreateTable(op) => on_heap(|| self.handle_create_table(op)).await,
            BatchOp::DropTable(op) => on_heap(|| self.handle_drop_table(op)).await,
            op @ BatchOp::RenameTable(_) => on_heap(|| self.handle_rename_table(op)).await,
            BatchOp::CreateIndex(op) => on_heap(|| self.handle_create_index(op)).await,
            BatchOp::DropIndex(op) => on_heap(|| self.handle_drop_index(op)).await,
            op @ BatchOp::RenameIndex(_) => on_heap(|| self.handle_rename_index(op)).await,

            // ── Buffer ─────────────────────────────────────────────────
            BatchOp::GetBufferConfig(op) => on_heap(|| self.handle_get_buffer_config(op)).await,
            BatchOp::SetBufferConfig(op) => on_heap(|| self.handle_set_buffer_config(op)).await,
            BatchOp::AlterBufferConfig(op) => on_heap(|| self.handle_alter_buffer_config(op)).await,

            // ── List ───────────────────────────────────────────────────
            BatchOp::List(op) => on_heap(|| self.handle_list(op)).await,

            // ── Users / Roles ──────────────────────────────────────────
            BatchOp::CreateUser(op) => on_heap(|| self.handle_create_user(op)).await,
            BatchOp::DropUser(op) => on_heap(|| self.handle_drop_user(op)).await,
            BatchOp::GrantRole(op) => on_heap(|| self.handle_grant_role(op)).await,
            BatchOp::RevokeRole(op) => on_heap(|| self.handle_revoke_role(op)).await,

            // ── Migration ──────────────────────────────────────────────
            op @ BatchOp::StartMigration(_) => on_heap(|| self.handle_start_migration(op)).await,
            op @ BatchOp::CommitMigration(_) => on_heap(|| self.handle_commit_migration(op)).await,
            op @ BatchOp::RollbackMigration(_) => {
                on_heap(|| self.handle_rollback_migration(op)).await
            }
            op @ BatchOp::MigrationStatus(_) => on_heap(|| self.handle_migration_status(op)).await,

            // ── Access control ─────────────────────────────────────────
            BatchOp::CreateGroup(op) => on_heap(|| self.handle_create_group(op)).await,
            BatchOp::DropGroup(op) => on_heap(|| self.handle_drop_group(op)).await,
            BatchOp::RenameGroup(op) => on_heap(|| self.handle_rename_group(op)).await,
            BatchOp::AddGroupMember(op) => on_heap(|| self.handle_add_group_member(op)).await,
            BatchOp::RemoveGroupMember(op) => on_heap(|| self.handle_remove_group_member(op)).await,

            // ── Function DDL ───────────────────────────────────────────
            op @ BatchOp::CreateFunction(_) => on_heap(|| self.handle_create_function(op)).await,
            op @ BatchOp::DropFunction(_) => on_heap(|| self.handle_drop_function(op)).await,
            op @ BatchOp::RenameFunction(_) => on_heap(|| self.handle_rename_function(op)).await,
            op @ BatchOp::DescribeFunction(_) => {
                on_heap(|| self.handle_describe_function(op)).await
            }
            op @ BatchOp::ExportFunction(_) => on_heap(|| self.handle_export_function(op)).await,
            op @ BatchOp::CheckFunction(_) => on_heap(|| self.handle_check_function(op)).await,
            op @ BatchOp::AlterFunction(_) => on_heap(|| self.handle_alter_function(op)).await,
            op @ BatchOp::CreateFunctionFolder(_) => {
                on_heap(|| self.handle_create_function_folder(op)).await
            }
            op @ BatchOp::RenameFunctionFolder(_) => {
                on_heap(|| self.handle_rename_function_folder(op)).await
            }

            // ── Validator DDL ──────────────────────────────────────
            // Review finding 3: ordinary replace / rename of a validator
            // with bindings takes the target admission of every binding
            // holder inside the admitted commit; the migration-owned
            // create handler reserves every holder EXCEPT its own
            // database (its fence the runner already holds). Drop of a
            // bound validator reserves the holders first under its Fence
            // admission so a fenced holder surfaces its exact refusal
            // code, then still refuses while bound; every validator
            // mutation also honours the validator-rename migration
            // namespace gate inside ShamirDb (see admin_validator.rs).
            // Global function DDL has no single target and deliberately
            // does not participate.
            op @ BatchOp::CreateValidator(_) | op @ BatchOp::RenameValidator(_) => {
                Self::dispatch_validator_registration(self, op).await
            }
            op @ BatchOp::DropValidator(_) => on_heap(|| self.handle_drop_validator(op)).await,

            // ── Declarative schema DDL (Phase A) ──────────────────────
            BatchOp::SetTableSchema(op) => on_heap(|| self.handle_set_table_schema(op)).await,
            BatchOp::AddSchemaRule(op) => on_heap(|| self.handle_add_schema_rule(op)).await,
            BatchOp::RemoveSchemaRule(op) => on_heap(|| self.handle_remove_schema_rule(op)).await,
            BatchOp::GetTableSchema(op) => on_heap(|| self.handle_get_table_schema(op)).await,
            BatchOp::DescribeTable(op) => on_heap(|| self.handle_describe_table(op)).await,

            // ── Retention / History ────────────────────────────────────
            op @ BatchOp::SetRetention(_) => on_heap(|| self.handle_set_retention(op)).await,
            op @ BatchOp::PurgeHistory(_) => on_heap(|| self.handle_purge_history(op)).await,
            op @ BatchOp::ChangesSince(_) => on_heap(|| self.handle_changes_since(op)).await,

            // ── Application schema migrations (R1c 2b-1) ───────────────
            // Routed through a boxed dispatcher so the status arm's await
            // state stays out of `execute_admin`'s own future (Windows
            // nested-Batch stack overflow; same mechanism as dispatch_repl).
            op @ BatchOp::ApplicationSchema(_) => Self::dispatch_schema_migration(self, op).await,

            // ── Node-local online backup (R2a step 3a, design D6) ─────
            // Boxed dispatcher for the same Windows nested-Batch stack
            // reason as above; all three are node-local, NOT
            // database-scoped, and run through the injected
            // `OnlineBackupAdminPort` (server registry).
            op if matches!(
                op,
                BatchOp::StartBackup(_) | BatchOp::BackupStatus(_) | BatchOp::CancelBackup(_)
            ) =>
            {
                Self::dispatch_online_backup(self, op).await
            }

            // ── Replication DDL (386-a) ────────────────────────────────
            // Round-14: routed through `dispatch_repl` so the replication
            // arms' await state stays out of `execute_admin`'s own future
            // (Round-12/14 Windows stack overflow).
            op if matches!(
                op,
                BatchOp::CreateReplicationProfile(_)
                    | BatchOp::DropReplicationProfile(_)
                    | BatchOp::CreatePublication(_)
                    | BatchOp::DropPublication(_)
                    | BatchOp::CreateSubscription(_)
                    | BatchOp::DropSubscription(_)
                    | BatchOp::AlterSubscription(_)
                    | BatchOp::ListPublications(_)
                    | BatchOp::ListSubscriptions(_)
                    | BatchOp::ReplicationStatus(_)
                    | BatchOp::ListJournalHolds(_)
                    | BatchOp::CancelJournalHold(_)
            ) =>
            {
                Self::dispatch_repl(self, op).await
            }

            // ── Interner (Stage 5d) ────────────────────────────────────
            op @ BatchOp::InternerDump(_) => on_heap(|| self.handle_interner_dump(op)).await,
            op @ BatchOp::InternerTouch(_) => on_heap(|| self.handle_interner_touch(op)).await,

            _ => Err(err("Not an admin operation".to_string())),
        }
    }
}

/// Mirror of `NestedTxBodyFuture` (batch_execute.rs): keeps the boxed
/// dispatcher futures' type off `dispatch_repl` / `dispatch_alter_repo`
/// signatures so `clippy::type_complexity` stays quiet under `-D warnings`.
type AdminDispatchFuture<'a> =
    Pin<Box<dyn Future<Output = Result<QueryResult, BatchError>> + Send + 'a>>;

impl ShamirAdminExecutor {
    /// The live instance of `repo` in the request's database.
    pub(super) fn live_repo(&self, repo: &str) -> Option<RepoInstance> {
        self.shamir.get_db(&self.db_name)?.get_repo(repo)
    }

    #[inline(never)]
    fn dispatch_target_admin<'a>(&'a self, op: &'a BatchOp) -> AdminDispatchFuture<'a> {
        Box::pin(async move {
            match op {
                BatchOp::CreateDb(op) => on_heap(|| self.handle_create_db(op)).await,
                BatchOp::DropDb(op) => on_heap(|| self.handle_drop_db(op)).await,
                BatchOp::RenameDb(op) => on_heap(|| self.handle_rename_db(op)).await,
                BatchOp::Chmod(op) => on_heap(|| self.handle_chmod(op)).await,
                BatchOp::Chown(op) => on_heap(|| self.handle_chown(op)).await,
                BatchOp::Chgrp(op) => on_heap(|| self.handle_chgrp(op)).await,
                BatchOp::AccessTree(_) => on_heap(|| self.handle_access_tree(op)).await,
                BatchOp::ListValidators(_) => on_heap(|| self.handle_list_validators(op)).await,
                BatchOp::BindValidator(_) | BatchOp::UnbindValidator(_) => {
                    on_heap(|| self.dispatch_validator_binding(op)).await
                }
                _ => unreachable!("not a target admin operation"),
            }
        })
    }

    /// Shared ACL-target admission filters the internal `__system__` store
    /// by name; the lifecycle layer reserves that name for the internal store.
    /// The returned reservation holds no control lock: table metadata writes reacquire it.
    pub(super) async fn authorize_admin_target_write(
        &self,
        db: Option<&str>,
        path: &ResourcePath,
        action: Action,
    ) -> Result<Option<SchemaMigrationLifecycleGuard<'_>>, BatchError> {
        let db = db.filter(|db| *db != SYSTEM_DB_NAME);
        self.authorize_admin_target_write_identity(db, path, action)
            .await
    }

    /// System-edge scoped variant for explicit wire validator Bind/Unbind:
    /// NO name exemption — the fence reservation resolves the SAME identity
    /// the bind itself resolves. A user database named `__system__` cannot
    /// exist (the name is reserved at create, rename and seed publication),
    /// so this is defence in depth: the internal system store's ACL behavior
    /// is untouched and a bind can never slip past the reservation by name.
    pub(super) async fn authorize_admin_binding_target_write(
        &self,
        db: Option<&str>,
        path: &ResourcePath,
        action: Action,
    ) -> Result<Option<SchemaMigrationLifecycleGuard<'_>>, BatchError> {
        self.authorize_admin_target_write_identity(db, path, action)
            .await
    }

    async fn authorize_admin_target_write_identity(
        &self,
        db: Option<&str>,
        path: &ResourcePath,
        action: Action,
    ) -> Result<Option<SchemaMigrationLifecycleGuard<'_>>, BatchError> {
        let _control = if db.is_some() {
            Some(self.shamir.lock_replication_control().await)
        } else {
            None
        };
        // Capture only; ACL still takes precedence over missing-target errors.
        let target = db.map(|db| (db, self.shamir.database_identity_for_fence(db)));
        self.shamir
            .authorize_access(&self.actor, path, action)
            .await
            .map_err(|error| BatchError::query_coded("", "access_denied", error.to_string()))?;
        let Some((db, id)) = target else {
            return Ok(None);
        };
        let missing = || BatchError::QueryError {
            alias: String::new(),
            message: format!("Database '{db}' not found"),
            code: None,
        };
        let id = id.ok_or_else(missing)?;
        let guard = self
            .shamir
            .reserve_admin_migration_target(id)
            .map_err(|code| match code {
                Some(code) => BatchError::query_coded(
                    "",
                    code,
                    format!(
                        "an application-schema migration holds the maintenance fence for \
                             database '{db}'; writes, DDL and stored-procedure calls are refused \
                             until it completes"
                    ),
                ),
                None => BatchError::QueryError {
                    alias: String::new(),
                    message: format!("another database operation is in progress for '{db}'"),
                    code: None,
                },
            })?;
        // Once verified, the reservation prevents rename/drop until the write finishes.
        if self.shamir.database_identity_for_fence(db) != Some(id) {
            return Err(missing());
        }
        Ok(Some(guard))
    }

    /// Review finding 3: ordinary wire dispatch for validator registration
    /// replace and rename (plain Fence admission; rename rejects a
    /// migration-body rename without the preflight proof — that goes
    /// through `handle_rename_validator` in execution.rs). The admitted
    /// commit inside ShamirDb compiles first, then holds ONE
    /// replication-control acquisition across the namespace gate, the
    /// authoritative binding snapshot, the target reservations and the
    /// persist + registry swap. Boxed for the same Windows nested-Batch
    /// stack reason as `dispatch_target_admin`.
    #[inline(never)]
    pub(super) fn dispatch_validator_registration<'a>(
        &'a self,
        op: &'a BatchOp,
    ) -> AdminDispatchFuture<'a> {
        Box::pin(async move {
            match op {
                BatchOp::CreateValidator(_) => {
                    on_heap(|| self.create_validator(op, ValidatorTargetAdmission::Fence)).await
                }
                BatchOp::RenameValidator(_) => on_heap(|| self.rename_validator(op)).await,
                _ => {
                    unreachable!(
                        "dispatch_validator_registration called with a non-registration op"
                    )
                }
            }
        })
    }

    /// Round-14: replication DDL dispatcher, kept OUT of `execute_admin`'s
    /// own future. `#[inline(never)]` + explicit boxing means the
    /// replication arms' await state lives on the heap, not in every
    /// `execute_admin` state machine along the nested-batch recursion
    /// (Round-12/14 Windows stack overflow).
    #[inline(never)]
    fn dispatch_repl<'a>(&'a self, op: &'a BatchOp) -> AdminDispatchFuture<'a> {
        Box::pin(async move {
            match op {
                BatchOp::CreateReplicationProfile(op) => {
                    on_heap(|| self.handle_create_replication_profile(op)).await
                }
                BatchOp::DropReplicationProfile(op) => {
                    on_heap(|| self.handle_drop_replication_profile(op)).await
                }
                BatchOp::CreatePublication(op) => {
                    on_heap(|| self.handle_create_publication(op)).await
                }
                BatchOp::DropPublication(op) => on_heap(|| self.handle_drop_publication(op)).await,
                BatchOp::CreateSubscription(op) => {
                    on_heap(|| self.handle_create_subscription(op)).await
                }
                BatchOp::DropSubscription(op) => {
                    on_heap(|| self.handle_drop_subscription(op)).await
                }
                BatchOp::AlterSubscription(op) => {
                    on_heap(|| self.handle_alter_subscription(op)).await
                }
                BatchOp::ListPublications(_) => on_heap(|| self.handle_list_publications()).await,
                BatchOp::ListSubscriptions(_) => on_heap(|| self.handle_list_subscriptions()).await,
                BatchOp::ReplicationStatus(_) => on_heap(|| self.handle_replication_status()).await,
                BatchOp::ListJournalHolds(op) => {
                    on_heap(|| self.handle_list_journal_holds(op)).await
                }
                BatchOp::CancelJournalHold(op) => {
                    on_heap(|| self.handle_cancel_journal_hold(op)).await
                }
                _ => Err(BatchError::QueryError {
                    alias: String::new(),
                    message: "Not a replication operation".to_string(),
                    code: None,
                }),
            }
        })
    }

    /// R1c 2b-1: application-schema migration dispatcher, boxed for the same
    /// reason as `dispatch_repl` — the status arm's durable-journal reads
    /// must not grow `execute_admin`'s own state machine.
    #[inline(never)]
    fn dispatch_schema_migration<'a>(&'a self, op: &'a BatchOp) -> AdminDispatchFuture<'a> {
        Box::pin(async move {
            match op {
                BatchOp::ApplicationSchema(_) => {
                    on_heap(|| self.handle_application_schema(op)).await
                }
                _ => Err(BatchError::QueryError {
                    alias: String::new(),
                    message: "Not an application-schema operation".to_string(),
                    code: None,
                }),
            }
        })
    }

    /// R2a step 3a (design D6): node-local online-backup dispatcher, boxed
    /// for the same Windows nested-Batch stack reason as
    /// `dispatch_schema_migration`.
    #[inline(never)]
    fn dispatch_online_backup<'a>(&'a self, op: &'a BatchOp) -> AdminDispatchFuture<'a> {
        Box::pin(async move {
            match op {
                BatchOp::StartBackup(_) => on_heap(|| self.handle_online_backup(op)).await,
                BatchOp::BackupStatus(_) => on_heap(|| self.handle_online_backup(op)).await,
                BatchOp::CancelBackup(_) => on_heap(|| self.handle_online_backup(op)).await,
                _ => Err(BatchError::QueryError {
                    alias: String::new(),
                    message: "Not an online-backup operation".to_string(),
                    code: None,
                }),
            }
        })
    }

    /// Node-local online backup (design `online-backup.md` section 4.7, D6):
    /// delegate to the injected `OnlineBackupAdminPort` (the server's
    /// `OnlineBackupRegistry`) and build the typed reply-record ID 27 from its
    /// result. NOT database-scoped; the defense-in-depth actor gate refuses
    /// any actor that is not `Actor::System` or `Actor::Admin(_)` with a typed
    /// `access_denied` error BEFORE the port is resolved.
    async fn handle_online_backup(&self, op: &BatchOp) -> Result<QueryResult, BatchError> {
        if !matches!(self.actor, Actor::System | Actor::Admin(_)) {
            return Err(BatchError::QueryError {
                alias: String::new(),
                message: "online backup requires administrator authority".to_string(),
                code: Some("access_denied".to_string()),
            });
        }
        let error = |error: crate::OnlineBackupAdminError| BatchError::QueryError {
            alias: String::new(),
            message: error.to_string(),
            code: Some(error.code().to_string()),
        };
        let port = self
            .shamir
            .online_backup_admin_port()
            .ok_or_else(|| error(crate::OnlineBackupAdminError::NotConfigured))?;
        let value = match op {
            BatchOp::StartBackup(op) => port.start(op.to.clone()).await,
            BatchOp::BackupStatus(_) => port.status().await,
            BatchOp::CancelBackup(_) => port.cancel().await,
            _ => {
                return Err(BatchError::QueryError {
                    alias: String::new(),
                    message: "Not an online-backup operation".to_string(),
                    code: None,
                });
            }
        };
        let value = value.map_err(error)?;
        let dto = match op {
            BatchOp::StartBackup(_) => BackupReceiptDto::Start(start_backup_receipt(&value)?),
            BatchOp::BackupStatus(_) => {
                BackupReceiptDto::Status(Box::new(status_backup_receipt(&value)?))
            }
            BatchOp::CancelBackup(_) => BackupReceiptDto::Cancel(cancel_backup_receipt(&value)?),
            _ => {
                return Err(BatchError::QueryError {
                    alias: String::new(),
                    message: "Not an online-backup operation".to_string(),
                    code: None,
                });
            }
        };
        admin_typed_result(TypedReplyDto::BackupReceipt(dto))
    }

    /// S5c-X Round-11 (item 5): ALTER REPO dispatcher, kept OUT of
    /// `execute_admin`'s own future. `#[inline(never)]` + explicit boxing
    /// means the durability path's (admission, catalogue persist, live
    /// policy swap) await state lives on the heap, not in every
    /// `execute_admin` state machine along the nested-Batch/ForEach
    /// recursion (Windows stack overflow in the repo_audit tests).
    #[inline(never)]
    fn dispatch_alter_repo<'a>(&'a self, op: &'a AlterRepoOp) -> AdminDispatchFuture<'a> {
        Box::pin(async move { on_heap(|| self.handle_alter_repo(op)).await })
    }

    /// Authorize a user-lifecycle op (`CreateUser` / `DropUser`) under the
    /// owner-delegation model.
    ///
    /// Two acceptance paths (either suffices):
    ///   1. **Global admin** — `Manage` on [`ResourcePath::Root`]. `System`
    ///      bypasses inside [`authorize_access`]. A global admin may manage
    ///      any user, scoped or not.
    ///   2. **Database owner** — when `scope == Some(db)` and the actor holds
    ///      `Manage` on [`ResourcePath::Database`] for that `db`. Lets a
    ///      database owner manage users bound to *their* database without
    ///      global-admin rights.
    ///
    /// Returns the original root-level [`AccessError`] when neither path
    /// admits, so the denial message reflects the admin domain.
    pub(super) async fn authorize_user_lifecycle(
        &self,
        scope: Option<&str>,
    ) -> Result<(), shamir_types::access::AccessError> {
        // Path 1: global admin (Manage on the root). System bypasses here.
        let root_decision = self
            .shamir
            .authorize_access(&self.actor, &ResourcePath::Root, Action::Manage)
            .await;
        if root_decision.is_ok() {
            return Ok(());
        }

        // Path 2: database owner of the user's scope.
        if let Some(db) = scope {
            if self
                .shamir
                .authorize_access(
                    &self.actor,
                    &ResourcePath::Database { db: db.to_string() },
                    Action::Manage,
                )
                .await
                .is_ok()
            {
                return Ok(());
            }
        }

        // Neither path admits — surface the root-level denial.
        root_decision
    }
}

fn backup_reply_err(message: impl Into<String>) -> BatchError {
    let message = message.into();
    BatchError::QueryError {
        alias: String::new(),
        message: format!("online backup reply: {message}"),
        code: Some("internal_error".to_string()),
    }
}

fn backup_map<'a>(
    value: &'a QueryValue,
    what: &str,
) -> Result<&'a TMap<String, QueryValue>, BatchError> {
    match value {
        QueryValue::Map(map) => Ok(map),
        _ => Err(backup_reply_err(format!("{what} must be a map"))),
    }
}

fn backup_req<'a>(
    map: &'a TMap<String, QueryValue>,
    key: &str,
    what: &str,
) -> Result<&'a QueryValue, BatchError> {
    map.get(key)
        .ok_or_else(|| backup_reply_err(format!("{what} is missing '{key}'")))
}

fn backup_req_str(
    map: &TMap<String, QueryValue>,
    key: &str,
    what: &str,
) -> Result<String, BatchError> {
    backup_req(map, key, what)?
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| backup_reply_err(format!("{what} member '{key}' must be a string")))
}

fn backup_opt_str(
    map: &TMap<String, QueryValue>,
    key: &str,
    what: &str,
) -> Result<Option<Option<String>>, BatchError> {
    match map.get(key) {
        None => Ok(None),
        Some(QueryValue::Null) => Ok(Some(None)),
        Some(value) => value
            .as_str()
            .map(|text| Some(Some(text.to_owned())))
            .ok_or_else(|| backup_reply_err(format!("{what} member '{key}' must be a string"))),
    }
}

fn backup_req_bool(
    map: &TMap<String, QueryValue>,
    key: &str,
    what: &str,
) -> Result<bool, BatchError> {
    backup_req(map, key, what)?
        .as_bool()
        .ok_or_else(|| backup_reply_err(format!("{what} member '{key}' must be a boolean")))
}

fn backup_req_u64(
    map: &TMap<String, QueryValue>,
    key: &str,
    what: &str,
) -> Result<u64, BatchError> {
    match backup_req(map, key, what)? {
        QueryValue::Int(value) if *value >= 0 => Ok(*value as u64),
        QueryValue::Big(value) => u64::try_from(value.clone())
            .map_err(|_| backup_reply_err(format!("{what} member '{key}' is out of range"))),
        _ => Err(backup_reply_err(format!(
            "{what} member '{key}' must be a non-negative integer"
        ))),
    }
}

fn backup_str_list(value: &QueryValue, what: &str) -> Result<Vec<String>, BatchError> {
    let QueryValue::List(items) = value else {
        return Err(backup_reply_err(format!("{what} must be a list")));
    };
    items
        .iter()
        .map(|item| {
            item.as_str()
                .map(str::to_owned)
                .ok_or_else(|| backup_reply_err(format!("{what} entries must be strings")))
        })
        .collect()
}

fn backup_progress(value: &QueryValue) -> Result<BackupProgress, BatchError> {
    let map = backup_map(value, "progress")?;
    let QueryValue::List(items) = backup_req(map, "per_repo", "progress")? else {
        return Err(backup_reply_err(
            "progress member 'per_repo' must be a list",
        ));
    };
    let mut per_repo = Vec::with_capacity(items.len());
    for item in items {
        let entry = backup_map(item, "progress per_repo entry")?;
        per_repo.push(BackupRepoProgress {
            repo: backup_req_str(entry, "repo", "progress per_repo entry")?,
            bytes_hashed: backup_req_u64(entry, "bytes_hashed", "progress per_repo entry")?,
            files_hashed: backup_req_u64(entry, "files_hashed", "progress per_repo entry")?,
        });
    }
    Ok(BackupProgress {
        stage: backup_req_str(map, "stage", "progress")?,
        failed_stage: backup_opt_str(map, "failed_stage", "progress")?,
        started_at_unix_ns: backup_req_str(map, "started_at_unix_ns", "progress")?,
        per_repo,
        last_error: backup_opt_str(map, "last_error", "progress")?,
    })
}

fn backup_schedule(value: &QueryValue) -> Result<BackupSchedule, BatchError> {
    let map = backup_map(value, "schedule")?;
    let last_run = match map.get("last_run") {
        None => None,
        Some(QueryValue::Null) => Some(None),
        Some(value) => {
            let run = backup_map(value, "schedule last_run")?;
            Some(Some(BackupScheduleLastRun {
                started_at_unix_ns: backup_req_str(run, "started_at_unix_ns", "schedule last_run")?,
                result: backup_req_str(run, "result", "schedule last_run")?,
                stage: backup_req_str(run, "stage", "schedule last_run")?,
                reason: backup_opt_str(run, "reason", "schedule last_run")?,
            }))
        }
    };
    let runs = backup_map(backup_req(map, "runs", "schedule")?, "schedule runs")?;
    Ok(BackupSchedule {
        enabled: backup_req_bool(map, "enabled", "schedule")?,
        interval_seconds: backup_req_u64(map, "interval_seconds", "schedule")?,
        window: backup_opt_str(map, "window", "schedule")?,
        keep_last: backup_req_u64(map, "keep_last", "schedule")?,
        run_on_start: backup_req_bool(map, "run_on_start", "schedule")?,
        next_run_unix_ns: backup_opt_str(map, "next_run_unix_ns", "schedule")?,
        last_run,
        runs: BackupScheduleRuns {
            scheduled_started: backup_req_u64(runs, "scheduled_started", "schedule runs")?,
            scheduled_skipped_busy: backup_req_u64(
                runs,
                "scheduled_skipped_busy",
                "schedule runs",
            )?,
            scheduled_skipped_window: backup_req_u64(
                runs,
                "scheduled_skipped_window",
                "schedule runs",
            )?,
            scheduled_failed: backup_req_u64(runs, "scheduled_failed", "schedule runs")?,
            scheduled_completed: backup_req_u64(runs, "scheduled_completed", "schedule runs")?,
            failure_streak: backup_req_u64(runs, "failure_streak", "schedule runs")?,
            retention_deleted: backup_req_u64(runs, "retention_deleted", "schedule runs")?,
            retention_failed: backup_req_u64(runs, "retention_failed", "schedule runs")?,
        },
    })
}

fn start_backup_receipt(value: &QueryValue) -> Result<StartBackupReceipt, BatchError> {
    let map = backup_map(value, "start")?;
    Ok(StartBackupReceipt {
        backup_id: backup_req_str(map, "backup_id", "start")?,
        destination: backup_req_str(map, "destination", "start")?,
    })
}

fn cancel_backup_receipt(value: &QueryValue) -> Result<CancelBackupReceipt, BatchError> {
    let map = backup_map(value, "cancel")?;
    Ok(CancelBackupReceipt {
        cancelled: backup_req_bool(map, "cancelled", "cancel")?,
    })
}

fn status_backup_receipt(value: &QueryValue) -> Result<StatusBackupReceipt, BatchError> {
    let map = backup_map(value, "status")?;
    let progress = backup_progress(backup_req(map, "progress", "status")?)?;
    let schedule = match map.get("schedule") {
        None => None,
        Some(QueryValue::Null) => Some(None),
        Some(value) => Some(Some(backup_schedule(value)?)),
    };
    Ok(StatusBackupReceipt {
        backup_id: backup_req_str(map, "backup_id", "status")?,
        destination: backup_req_str(map, "destination", "status")?,
        dest_dir: backup_opt_str(map, "dest_dir", "status")?,
        started_at_unix_ns: backup_req_str(map, "started_at_unix_ns", "status")?,
        running: backup_req_bool(map, "running", "status")?,
        cancel_requested: backup_req_bool(map, "cancel_requested", "status")?,
        stage: backup_req_str(map, "stage", "status")?,
        progress,
        excluded_repos: backup_str_list(
            backup_req(map, "excluded_repos", "status")?,
            "status member 'excluded_repos'",
        )?,
        repos_in_snapshot: backup_req_u64(map, "repos_in_snapshot", "status")?,
        repos_created_during: backup_req_u64(map, "repos_created_during", "status")?,
        last_error: backup_opt_str(map, "last_error", "status")?,
        schedule,
    })
}
