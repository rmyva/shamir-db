//! Admin handlers: CreateUser, DropUser, GrantRole, RevokeRole.
//!
//! Task #559 re-targeted the storage half of each handler off shamir-db's
//! own (historically ineffective) Store B `users_table()`/`roles_table()`
//! onto the injected [`UserAdminPort`] (implemented by the embedding layer
//! over the real durable directory). The authorization gates stay EXACTLY
//! where they were:
//!   - `authorize_user_lifecycle` for create/drop (owner-delegation),
//!   - `Manage(Root)` for grant/revoke.
//!
//! `CreateRole`/`DropRole`/`RenameRole` were deleted entirely (a "role" is
//! now a plain string label on directory users — no role object exists).
//! Without an installed port these four handlers return `not_supported`
//! (hard cutover, not a soft Store-B fallback).

use crate::access::{Action, Actor, ResourceMeta, ResourcePath};
use crate::query::batch::BatchError;
use crate::query::read::QueryResult;
use crate::types::value::QueryValue;
use crate::DbResult;
use shamir_types::access::principal64;
use shamir_types::mpack;

use super::admin_dispatch::ShamirAdminExecutor;
use super::helpers::admin_result;

impl ShamirAdminExecutor {
    pub(super) async fn handle_create_user(
        &self,
        op: &crate::query::auth::CreateUserOp,
    ) -> Result<QueryResult, BatchError> {
        let err_code = |code: &str, msg: String| BatchError::QueryError {
            alias: String::new(),
            message: msg,
            code: Some(code.to_string()),
        };
        let err_access =
            |e: shamir_types::access::AccessError| err_code("access_denied", e.to_string());

        // Authorization (owner-delegation): a global admin (Manage on
        // root) may create any user; a database owner may create users
        // scoped to their own database. System bypasses.
        self.authorize_user_lifecycle(op.database.as_deref())
            .await
            .map_err(err_access)?;

        // Storage half: route through the injected UserAdminPort. Argon2id
        // derivation happens INSIDE the port impl (shamir-db never touches
        // SCRAM crypto). Without a port this is a hard `not_supported` —
        // the retirement of Store B is a behavioural cutover, not a soft
        // fallback.
        let Some(port) = self.shamir.user_admin_port() else {
            return Err(err_code(
                "not_supported",
                "user administration is not configured on this server".to_string(),
            ));
        };
        let user_id = port
            .create_user(
                &op.create_user,
                op.password.reveal(),
                op.roles.clone(),
                op.database.clone(),
            )
            .await
            .map_err(|e| err_code(e.code(), e.to_string()))?;
        // The directory may have stored the name in another form.
        let stored = self
            .shamir
            .principal_resolver()
            .and_then(|resolver| resolver.resolve(principal64(user_id)));
        let name = stored.map_or_else(|| op.create_user.clone(), |user| user.name);
        Ok(admin_result(mpack!({
            "created_user": @(QueryValue::Str(name)),
        })))?
    }

    /// Catalogue objects `owner` owns, as "count kind" for each kind held.
    async fn owned_objects(&self, owner: Actor) -> DbResult<Vec<String>> {
        let store = self.shamir.system_store();
        let kinds = [
            ("database(s)", store.load_databases().await?),
            ("repository(ies)", store.load_repositories().await?),
            ("table(s)", store.load_tables().await?),
            ("function(s)", store.load_functions().await?),
            ("function folder(s)", store.load_function_folders().await?),
            ("group(s)", store.load_groups().await?),
            ("validator(s)", store.load_validators().await?),
        ];
        Ok(kinds
            .iter()
            .filter_map(|(kind, rows)| {
                let owned = rows
                    .iter()
                    .filter(|row| ResourceMeta::from_record(row).owner == owner)
                    .count();
                (owned > 0).then(|| format!("{owned} {kind}"))
            })
            .collect())
    }

    pub(super) async fn handle_drop_user(
        &self,
        op: &crate::query::auth::DropUserOp,
    ) -> Result<QueryResult, BatchError> {
        let err_code = |code: &str, msg: String| BatchError::QueryError {
            alias: String::new(),
            message: msg,
            code: Some(code.to_string()),
        };
        let err_access =
            |e: shamir_types::access::AccessError| err_code("access_denied", e.to_string());

        // Keep the target lookup, scope authorization, ownership scan and drop
        // under one ownership-gate interval. A name may resolve to a different
        // account while a request waits for this gate; checking a scope found
        // before acquiring it would authorize the wrong target.
        let _ownership_gate = self.shamir.ownership_gate().write().await;
        let resolver = self.shamir.principal_resolver();
        // Resolve the principal exactly once inside the ownership gate. A
        // login-form fallback can be authorized for its found scope, but the
        // exact-name check below still prevents mutation of that other account.
        let user = resolver.and_then(|resolver| resolver.resolve_by_name(&op.drop_user));
        // The target scope was resolved under the ownership gate above. A
        // login-form lookup can find a different stored account; that match
        // is used for authorization only, then refused below before mutation.
        self.authorize_user_lifecycle(user.as_ref().and_then(|user| user.database.as_deref()))
            .await
            .map_err(err_access)?;

        let Some(port) = self.shamir.user_admin_port() else {
            return Err(err_code(
                "not_supported",
                "user administration is not configured on this server".to_string(),
            ));
        };
        // Exact spelling is required for DROP USER. A normalized lookup of a
        // shadowed common-form account is not permission to delete that match.
        if let Some(resolved) = user
            .as_ref()
            .filter(|resolved| resolved.name != op.drop_user)
        {
            log::warn!(
                "DROP USER spelling does not exactly match stored account '{}': requested '{}'; no account was changed",
                resolved.name,
                op.drop_user
            );
            if op.if_exists {
                return admin_result(mpack!({
                    "dropped_user": @(QueryValue::Str(op.drop_user.clone())),
                    "existed": @(QueryValue::Bool(false)),
                }));
            }
            return Err(err_code(
                "not_found",
                format!(
                    "user '{}' differs from login-form match '{}'; the stored account was not changed",
                    op.drop_user,
                    resolved.name
                ),
            ));
        }
        let Some(user) = user else {
            if resolver.is_none() {
                return Err(err_code(
                    "not_supported",
                    "user administration is not configured on this server".to_string(),
                ));
            }
            if op.if_exists {
                return admin_result(mpack!({
                    "dropped_user": @(QueryValue::Str(op.drop_user.clone())),
                    "existed": @(QueryValue::Bool(false)),
                }));
            }
            return Err(err_code(
                "not_found",
                format!("user '{}' does not resolve in the directory", op.drop_user),
            ));
        };
        // Objects would keep an owner that no longer exists.
        let owned = self
            .owned_objects(Actor::User(user.principal64))
            .await
            .map_err(|e| err_code("query", e.to_string()))?;
        if !owned.is_empty() {
            return Err(err_code(
                "validation",
                format!(
                    "user '{}' still owns {}; change their owner first",
                    user.name,
                    owned.join(", ")
                ),
            ));
        }
        let existed = port
            .drop_user(&user.name)
            .await
            .map_err(|e| err_code(e.code(), e.to_string()))?;
        if !existed && !op.if_exists {
            return Err(err_code(
                "not_found",
                format!("user '{}' was absent when the drop committed", user.name),
            ));
        }
        let answer_name = if existed {
            user.name
        } else {
            op.drop_user.clone()
        };
        Ok(admin_result(mpack!({
            "dropped_user": @(QueryValue::Str(answer_name)),
            "existed": @(QueryValue::Bool(existed)),
        })))?
    }

    pub(super) async fn handle_grant_role(
        &self,
        op: &crate::query::auth::GrantRoleOp,
    ) -> Result<QueryResult, BatchError> {
        let err_code = |code: &str, msg: String| BatchError::QueryError {
            alias: String::new(),
            message: msg,
            code: Some(code.to_string()),
        };
        let err_access =
            |e: shamir_types::access::AccessError| err_code("access_denied", e.to_string());

        // Role grants are global-admin only (Manage on the root).
        self.shamir
            .authorize_access(&self.actor, &ResourcePath::Root, Action::Manage)
            .await
            .map_err(err_access)?;

        let Some(port) = self.shamir.user_admin_port() else {
            return Err(err_code(
                "not_supported",
                "user administration is not configured on this server".to_string(),
            ));
        };
        let user = self
            .shamir
            .principal_resolver()
            .and_then(|resolver| resolver.resolve_by_name(&op.user))
            .map_or_else(|| op.user.clone(), |user| user.name);
        if let Err(e) = port.grant_role(&user, &op.grant_role).await {
            return Err(err_code(e.code(), e.to_string()));
        }
        Ok(admin_result(mpack!({
            "granted_role": @(QueryValue::Str(op.grant_role.clone())),
            "user": @(QueryValue::Str(user)),
        })))?
    }

    pub(super) async fn handle_revoke_role(
        &self,
        op: &crate::query::auth::RevokeRoleOp,
    ) -> Result<QueryResult, BatchError> {
        let err_code = |code: &str, msg: String| BatchError::QueryError {
            alias: String::new(),
            message: msg,
            code: Some(code.to_string()),
        };
        let err_access =
            |e: shamir_types::access::AccessError| err_code("access_denied", e.to_string());

        // Role revokes are global-admin only (Manage on the root).
        self.shamir
            .authorize_access(&self.actor, &ResourcePath::Root, Action::Manage)
            .await
            .map_err(err_access)?;

        let Some(port) = self.shamir.user_admin_port() else {
            return Err(err_code(
                "not_supported",
                "user administration is not configured on this server".to_string(),
            ));
        };
        let user = self
            .shamir
            .principal_resolver()
            .and_then(|resolver| resolver.resolve_by_name(&op.user))
            .map_or_else(|| op.user.clone(), |user| user.name);
        if let Err(e) = port.revoke_role(&user, &op.revoke_role).await {
            return Err(err_code(e.code(), e.to_string()));
        }
        Ok(admin_result(mpack!({
            "revoked_role": @(QueryValue::Str(op.revoke_role.clone())),
            "user": @(QueryValue::Str(user)),
        })))?
    }
}
