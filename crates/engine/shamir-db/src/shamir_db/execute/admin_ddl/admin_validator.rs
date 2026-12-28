//! Admin handlers: CreateValidator, DropValidator, RenameValidator, BindValidator, UnbindValidator, ListValidators.

use base64::Engine;
use shamir_types::core::own_frame::on_heap;

use crate::access::{Action, ResourcePath};
use crate::query::batch::{BatchError, BatchOp};
use crate::query::read::QueryResult;
use crate::shamir_db::shamir_db::{
    FunctionSource, ValidatorRegistrationError, ValidatorRenameMigration, ValidatorTargetAdmission,
};
use crate::types::value::QueryValue;
use crate::DbError;
use shamir_types::mpack;

use super::admin_dispatch::{explicit_migration_target, ShamirAdminExecutor};
use super::helpers::{admin_result, admin_typed_result};
use super::scope_pin::NameHeld;
use crate::shamir_db::execute::admin_function_wire::validate_lang;
use shamir_query_types::read::receipts::{
    FunctionValidatorReceiptDto, ListValidatorsReceipt, TypedReplyDto, ValidatorBindingRow,
};

impl ShamirAdminExecutor {
    /// Migration-owned entry (review finding 3): the apply runner already
    /// holds the migration fence of its OWN database, so the admitted
    /// commit reserves every binding holder EXCEPT that identity — a
    /// foreign fenced holder is still refused. Ordinary wire dispatch goes
    /// through `dispatch_validator_registration` (no exemption).
    pub(super) async fn handle_create_validator(
        &self,
        batch_op: &BatchOp,
    ) -> Result<QueryResult, BatchError> {
        let exempt = self.shamir.database_identity_for_fence(&self.db_name);
        on_heap(|| self.create_validator(batch_op, ValidatorTargetAdmission::FenceExcept(exempt)))
            .await
    }

    pub(super) async fn create_validator(
        &self,
        batch_op: &BatchOp,
        admission: ValidatorTargetAdmission,
    ) -> Result<QueryResult, BatchError> {
        let BatchOp::CreateValidator(op) = batch_op else {
            unreachable!("handle_create_validator called with non-CreateValidator op");
        };

        let err = |msg: String| BatchError::QueryError {
            alias: String::new(),
            message: msg,
            code: None,
        };
        let err_code = |code: &str, msg: String| BatchError::QueryError {
            alias: String::new(),
            message: msg,
            code: Some(code.to_string()),
        };
        let err_access =
            |e: shamir_types::access::AccessError| err_code("access_denied", e.to_string());

        self.shamir
            .authorize_access(
                &self.actor,
                &ResourcePath::FunctionNamespace,
                Action::Create,
            )
            .await
            .map_err(err_access)?;
        // Review finding 3: an ordinary replace that swaps the artifact
        // under an ID with bindings changes the validation behavior of
        // every bound table. The admitted commit (inside ShamirDb) compiles
        // the candidate first, then holds ONE replication-control
        // acquisition across the authoritative binding snapshot, the
        // target reservations and the persist + registry swap — no
        // per-target ACL is invented; the registration ACL above precedes
        // admission.
        // Lang-aware dispatch, mirroring the function wire (`validate_lang`):
        // the explicit `lang` must name the supplied payload field.
        let payload_kind = if op.source.is_some() {
            Some("source")
        } else if op.wasm.is_some() {
            Some("wasm")
        } else {
            None
        };
        if let Some(bad_lang) = validate_lang(op.lang.as_deref(), payload_kind).err() {
            return Err(err_code("invalid_request", bad_lang));
        }
        let id = if let Some(ref source) = op.source {
            debug_assert_eq!(op.lang.as_deref(), Some("shamir"));
            on_heap(|| {
                self.shamir.create_validator_admitted(
                    &op.create_validator,
                    FunctionSource::Shamir(source),
                    op.replace,
                    self.actor.clone(),
                    admission,
                )
            })
            .await
            .map_err(|e| e.into_batch_error(|e| err(e.to_string())))?
        } else if let Some(ref wasm_b64) = op.wasm {
            let wasm_bytes = base64::engine::general_purpose::STANDARD
                .decode(wasm_b64)
                .map_err(|e| err(format!("invalid base64 wasm: {}", e)))?;
            on_heap(|| {
                self.shamir.create_validator_admitted(
                    &op.create_validator,
                    FunctionSource::Wasm(&wasm_bytes),
                    op.replace,
                    self.actor.clone(),
                    admission,
                )
            })
            .await
            .map_err(|e| e.into_batch_error(|e| err(e.to_string())))?
        } else {
            return Err(err(
                "create_validator requires either 'source' or 'wasm'".to_string()
            ));
        };
        Ok(admin_result(mpack!({
            "created_validator": @(QueryValue::Str(op.create_validator.clone())),
            "id": @(QueryValue::Str(id.to_string())),
        })))?
    }

    pub(super) async fn handle_drop_validator(
        &self,
        batch_op: &BatchOp,
    ) -> Result<QueryResult, BatchError> {
        let BatchOp::DropValidator(op) = batch_op else {
            unreachable!("handle_drop_validator called with non-DropValidator op");
        };

        let err = |msg: String| BatchError::QueryError {
            alias: String::new(),
            message: msg,
            code: None,
        };
        let err_code = |code: &str, msg: String| BatchError::QueryError {
            alias: String::new(),
            message: msg,
            code: Some(code.to_string()),
        };
        let err_access =
            |e: shamir_types::access::AccessError| err_code("access_denied", e.to_string());

        // Auth runs BEFORE the if_exists existence probe (#995): an
        // unauthorized caller must not be able to learn whether a validator
        // they have no Delete right on exists, by toggling if_exists and
        // observing the distinguishable outcomes (silent {"existed": false}
        // no-op vs access_denied). This is a pre-auth existence oracle
        // otherwise. Mirrors #989's fix for handle_drop_index/handle_rename_index.
        self.shamir
            .authorize_access(
                &self.actor,
                &ResourcePath::FunctionNamespace,
                Action::Delete,
            )
            .await
            .map_err(err_access)?;

        // if_exists early-exit: validator not registered → no-op.
        if op.if_exists
            && self
                .shamir
                .validators()
                .id_for_name(&op.drop_validator)
                .is_none()
        {
            return Ok(admin_result(mpack!({
                "dropped_validator": @(QueryValue::Str(op.drop_validator.clone())),
                "existed": false,
            })))?;
        }

        // Ordinary wire drop: Fence admission reserves the binding
        // holders first, so a fenced holder surfaces its exact stable
        // refusal code; an unfenced bound validator still refuses with the
        // previous still-bound message (mapped as a plain Db error here).
        let existed = on_heap(|| {
            self.shamir.drop_validator_admitted(
                &op.drop_validator,
                self.actor.clone(),
                ValidatorTargetAdmission::Fence,
            )
        })
        .await
        .map_err(|e| e.into_batch_error(|e| err(e.to_string())))?;
        Ok(admin_result(mpack!({
            "dropped_validator": @(QueryValue::Str(op.drop_validator.clone())),
            "existed": @(QueryValue::Bool(existed)),
        })))?
    }

    /// Ordinary wire rename dispatch: Fence admission (every binding
    /// holder reserved; the namespace gate refuses under a migration).
    pub(super) async fn rename_validator(
        &self,
        batch_op: &BatchOp,
    ) -> Result<QueryResult, BatchError> {
        let BatchOp::RenameValidator(op) = batch_op else {
            unreachable!("rename_validator called with non-RenameValidator op");
        };

        let err = |msg: String| BatchError::QueryError {
            alias: String::new(),
            message: msg,
            code: None,
        };
        let err_access = |e: shamir_types::access::AccessError| {
            BatchError::query_coded("", "access_denied", e.to_string())
        };

        self.shamir
            .authorize_access(&self.actor, &ResourcePath::FunctionNamespace, Action::Write)
            .await
            .map_err(err_access)?;
        // Review finding 3: rename re-keys the durable catalogue record of
        // the ID the bound tables invoke, so bound databases are consulted
        // the same way as for replace — under the same single exclusion
        // domain inside the admitted commit.
        on_heap(|| {
            self.shamir.rename_validator_admitted(
                &op.rename_validator,
                &op.to,
                ValidatorTargetAdmission::Fence,
            )
        })
        .await
        .map_err(|e: ValidatorRegistrationError| e.into_batch_error(|e| err(e.to_string())))?;
        Ok(admin_result(mpack!({
            "renamed_validator": @(QueryValue::Str(op.rename_validator.clone())),
            "to": @(QueryValue::Str(op.to.clone())),
        })))?
    }

    /// Migration-owned entry (brief 84 item 3): the apply runner hands the
    /// `ValidatorRenameMigration` guard its step-10 preflight returned as
    /// the gate-ownership proof. `None` is REFUSED — an ordinary (non-
    /// migration) rename dispatches through `rename_validator` with the
    /// `Fence` admission instead; there is no blind bypass. Normal ACL
    /// (FunctionNamespace Write) is reused unchanged; the proof only
    /// replaces the target-admission reservation inside ShamirDb.
    pub(super) async fn handle_rename_validator(
        &self,
        batch_op: &BatchOp,
        rename: Option<&ValidatorRenameMigration<'_>>,
    ) -> Result<QueryResult, BatchError> {
        let BatchOp::RenameValidator(op) = batch_op else {
            unreachable!("handle_rename_validator called with non-RenameValidator op");
        };

        let err = |msg: String| BatchError::QueryError {
            alias: String::new(),
            message: msg,
            code: None,
        };
        let err_access = |e: shamir_types::access::AccessError| {
            BatchError::query_coded("", "access_denied", e.to_string())
        };

        let Some(proof) = rename else {
            return Err(err(
                "rename_validator in a migration body requires the migration's \
                 validator-rename capability (missing preflight proof)"
                    .to_string(),
            ));
        };

        // Reuse the ordinary rename ACL unchanged.
        self.shamir
            .authorize_access(&self.actor, &ResourcePath::FunctionNamespace, Action::Write)
            .await
            .map_err(err_access)?;
        // The proof verifies every CURRENT binding-holder identity against
        // its retained reservations inside ShamirDb before the re-key.
        on_heap(|| {
            self.shamir
                .rename_validator_for_migration(&op.rename_validator, &op.to, proof)
        })
        .await
        .map_err(|e: ValidatorRegistrationError| e.into_batch_error(|e| err(e.to_string())))?;
        Ok(admin_result(mpack!({
            "renamed_validator": @(QueryValue::Str(op.rename_validator.clone())),
            "to": @(QueryValue::Str(op.to.clone())),
        })))?
    }

    /// Ordinary dispatch reserves the target after ACL. Migration apply calls
    /// the handlers below directly while holding its own migration gate.
    pub(super) async fn dispatch_validator_binding(
        &self,
        op: &BatchOp,
    ) -> Result<QueryResult, BatchError> {
        match op {
            BatchOp::BindValidator(_) => on_heap(|| self.bind_validator(op, true)).await,
            BatchOp::UnbindValidator(_) => on_heap(|| self.unbind_validator(op, true)).await,
            _ => unreachable!("dispatch_validator_binding called with a non-binding op"),
        }
    }

    pub(super) async fn handle_bind_validator(
        &self,
        batch_op: &BatchOp,
    ) -> Result<QueryResult, BatchError> {
        on_heap(|| self.bind_validator(batch_op, false)).await
    }

    async fn bind_validator(
        &self,
        batch_op: &BatchOp,
        reserve_target: bool,
    ) -> Result<QueryResult, BatchError> {
        let BatchOp::BindValidator(op) = batch_op else {
            unreachable!("handle_bind_validator called with non-BindValidator op");
        };

        let err = |msg: String| BatchError::QueryError {
            alias: String::new(),
            message: msg,
            code: None,
        };
        let path = ResourcePath::table(&op.db, &op.repo, &op.table);
        let repo_of = || {
            self.shamir
                .get_db(&op.db)
                .and_then(|db| db.get_repo(&op.repo))
        };
        let held = NameHeld::observe(&self.actor, repo_of(), &op.table);
        let _reservation = if reserve_target {
            self.authorize_admin_binding_target_write(
                explicit_migration_target(batch_op),
                &path,
                Action::Write,
            )
            .await?
        } else {
            // The migration runner already owns the fence, but still needs ACL.
            self.shamir
                .authorize_access(&self.actor, &path, Action::Write)
                .await
                .map_err(|error| BatchError::query_coded("", "access_denied", error.to_string()))?;
            None
        };
        // The write below is by name: it must still be the authorized table.
        let control = self.shamir.lock_replication_control().await;
        held.require(repo_of(), &op.table)?;
        on_heap(|| {
            self.shamir.bind_validator_locked(
                (op.db.as_str(), op.repo.as_str(), op.table.as_str()),
                &op.bind_validator,
                op.ops.clone(),
                op.priority,
                &control,
            )
        })
        .await
        .map_err(|e| match e {
            DbError::Conflict(_) => BatchError::query_coded("", "tx_conflict", e.to_string()),
            _ => err(e.to_string()),
        })?;
        Ok(admin_result(mpack!({
            "bound_validator": @(QueryValue::Str(op.bind_validator.clone())),
            "table": @(QueryValue::Str(op.table.clone())),
        })))?
    }

    pub(super) async fn handle_unbind_validator(
        &self,
        batch_op: &BatchOp,
    ) -> Result<QueryResult, BatchError> {
        on_heap(|| self.unbind_validator(batch_op, false)).await
    }

    async fn unbind_validator(
        &self,
        batch_op: &BatchOp,
        reserve_target: bool,
    ) -> Result<QueryResult, BatchError> {
        let BatchOp::UnbindValidator(op) = batch_op else {
            unreachable!("handle_unbind_validator called with non-UnbindValidator op");
        };

        let err = |msg: String| BatchError::QueryError {
            alias: String::new(),
            message: msg,
            code: None,
        };
        let path = ResourcePath::table(&op.db, &op.repo, &op.table);
        let repo_of = || {
            self.shamir
                .get_db(&op.db)
                .and_then(|db| db.get_repo(&op.repo))
        };
        let held = NameHeld::observe(&self.actor, repo_of(), &op.table);
        let _reservation = if reserve_target {
            self.authorize_admin_binding_target_write(
                explicit_migration_target(batch_op),
                &path,
                Action::Write,
            )
            .await?
        } else {
            // The migration runner already owns the fence, but still needs ACL.
            self.shamir
                .authorize_access(&self.actor, &path, Action::Write)
                .await
                .map_err(|error| BatchError::query_coded("", "access_denied", error.to_string()))?;
            None
        };
        let control = self.shamir.lock_replication_control().await;
        held.require(repo_of(), &op.table)?;
        let removed = on_heap(|| {
            self.shamir.unbind_validator_locked(
                &op.db,
                &op.repo,
                &op.table,
                &op.unbind_validator,
                &control,
            )
        })
        .await
        .map_err(|e| match e {
            DbError::Conflict(_) => BatchError::query_coded("", "tx_conflict", e.to_string()),
            _ => err(e.to_string()),
        })?;
        Ok(admin_result(mpack!({
            "unbound_validator": @(QueryValue::Str(op.unbind_validator.clone())),
            "table": @(QueryValue::Str(op.table.clone())),
            "existed": @(QueryValue::Bool(removed)),
        })))?
    }

    pub(super) async fn handle_list_validators(
        &self,
        batch_op: &BatchOp,
    ) -> Result<QueryResult, BatchError> {
        let BatchOp::ListValidators(op) = batch_op else {
            unreachable!("handle_list_validators called with non-ListValidators op");
        };

        let err = |msg: String| BatchError::QueryError {
            alias: String::new(),
            message: msg,
            code: None,
        };
        let err_code = |code: &str, msg: String| BatchError::QueryError {
            alias: String::new(),
            message: msg,
            code: Some(code.to_string()),
        };
        let err_access =
            |e: shamir_types::access::AccessError| err_code("access_denied", e.to_string());

        // Auth: Read on the target Table.
        let repo_of = || {
            self.shamir
                .get_db(&op.db)
                .and_then(|db| db.get_repo(&op.repo))
        };
        let held = NameHeld::observe(&self.actor, repo_of(), &op.list_validators);
        self.shamir
            .authorize_access(
                &self.actor,
                &ResourcePath::Table {
                    db: op.db.clone(),
                    store: op.repo.clone(),
                    table: op.list_validators.clone(),
                },
                Action::Read,
            )
            .await
            .map_err(err_access)?;
        let bindings = self
            .shamir
            .list_validator_bindings(&op.db, &op.repo, &op.list_validators)
            .await
            .map_err(|e| err(e.to_string()))?;
        held.require(repo_of(), &op.list_validators)?;
        let validators = bindings
            .iter()
            .map(|b| ValidatorBindingRow {
                validator_id: b.validator_id.to_string(),
                priority: b.priority,
            })
            .collect();
        admin_typed_result(TypedReplyDto::FunctionValidatorReceipt(
            FunctionValidatorReceiptDto::ListValidators(ListValidatorsReceipt {
                validators,
                table: op.list_validators.clone(),
            }),
        ))
    }
}
