//! Admin handlers: GetBufferConfig, SetBufferConfig, AlterBufferConfig.

use crate::access::{Action, ResourcePath};
use crate::engine::table::TableManager;
use crate::query::batch::BatchError;
use crate::query::read::QueryResult;
use crate::storage::storage_membuffer::MemBufferConfig;

use super::admin_dispatch::ShamirAdminExecutor;
use super::helpers::{admin_typed_result, apply_patch, dto_from_storage, storage_from_dto};
use super::scope_pin::NameHeld;
use shamir_query_types::read::receipts::{BufferConfigOpKind, BufferConfigReceipt, TypedReplyDto};

/// Refuse a change that would have no effect on the records of `table`.
///
/// Without a buffer no member acts. With one, every write goes through to the
/// storage engine, so the two write-back members stay at their default (or at
/// the value an earlier release stored).
async fn refuse_ineffective_change(
    table: &TableManager,
    flush_interval_ms: Option<u64>,
    flush_batch_size: Option<usize>,
) -> Result<(), BatchError> {
    let refuse = |message: String| BatchError::QueryError {
        alias: String::new(),
        message,
        code: Some("buffer_config_no_effect".to_string()),
    };
    if !table.records_are_buffered() {
        return Err(refuse(
            "the records of this table have no buffer (an in_memory or hybrid repository has \
             none, nor one recorded as fjall_raw), so a buffer configuration would have no effect"
                .to_string(),
        ));
    }
    let default = MemBufferConfig::default();
    let stored = table
        .get_buffer_config()
        .await
        .map_err(|e| BatchError::QueryError {
            alias: String::new(),
            message: e.to_string(),
            code: None,
        })?
        .unwrap_or_default();
    let fixed = |member: &str, value: u64| {
        refuse(format!(
            "{member} has no effect, no write is delayed: \
             leave it at {value} (or omit it in an alter)"
        ))
    };
    if flush_interval_ms
        .is_some_and(|v| v != default.flush_interval_ms && v != stored.flush_interval_ms)
    {
        return Err(fixed("flush_interval_ms", stored.flush_interval_ms));
    }
    if flush_batch_size
        .is_some_and(|v| v != default.flush_batch_size && v != stored.flush_batch_size)
    {
        return Err(fixed("flush_batch_size", stored.flush_batch_size as u64));
    }
    Ok(())
}

impl ShamirAdminExecutor {
    pub(super) async fn handle_get_buffer_config(
        &self,
        op: &crate::query::admin::GetBufferConfigOp,
    ) -> Result<QueryResult, BatchError> {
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

        let held = NameHeld::observe(&self.actor, self.live_repo(&op.repo), &op.get_buffer_config);
        self.shamir
            .authorize_access(
                &self.actor,
                &ResourcePath::table(
                    self.db_name.clone(),
                    op.repo.clone(),
                    op.get_buffer_config.clone(),
                ),
                Action::Read,
            )
            .await
            .map_err(err_access)?;
        let db = self
            .shamir
            .get_db(&self.db_name)
            .ok_or_else(|| err(format!("Database '{}' not found", self.db_name)))?;
        let table = db
            .get_table(&op.repo, &op.get_buffer_config)
            .await
            .map_err(|e| err(e.to_string()))?;
        held.require(self.live_repo(&op.repo), &op.get_buffer_config)?;
        let cfg = table
            .get_buffer_config()
            .await
            .map_err(|e| err(e.to_string()))?;
        let config = match cfg {
            Some(c) => Some(Some(dto_from_storage(&c))),
            None => Some(None),
        };
        admin_typed_result(TypedReplyDto::BufferConfig(BufferConfigReceipt {
            config,
            op_kind: BufferConfigOpKind::Get,
            table: op.get_buffer_config.clone(),
            repo: op.repo.clone(),
        }))
    }

    pub(super) async fn handle_set_buffer_config(
        &self,
        op: &crate::query::admin::SetBufferConfigOp,
    ) -> Result<QueryResult, BatchError> {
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

        let held = NameHeld::observe(&self.actor, self.live_repo(&op.repo), &op.set_buffer_config);
        self.shamir
            .authorize_access(
                &self.actor,
                &ResourcePath::table(
                    self.db_name.clone(),
                    op.repo.clone(),
                    op.set_buffer_config.clone(),
                ),
                Action::Manage,
            )
            .await
            .map_err(err_access)?;
        let db = self
            .shamir
            .get_db(&self.db_name)
            .ok_or_else(|| err(format!("Database '{}' not found", self.db_name)))?;
        let table = db
            .get_table(&op.repo, &op.set_buffer_config)
            .await
            .map_err(|e| err(e.to_string()))?;
        held.require(self.live_repo(&op.repo), &op.set_buffer_config)?;
        let storage_cfg = storage_from_dto(&op.config);
        refuse_ineffective_change(
            &table,
            Some(storage_cfg.flush_interval_ms),
            Some(storage_cfg.flush_batch_size),
        )
        .await?;
        table
            .set_buffer_config(&storage_cfg)
            .await
            .map_err(|e| err(e.to_string()))?;
        // Post-mutation state: infallible construction, no `to_qv` after the
        // committed mutation (stage-2 freeze).
        admin_typed_result(TypedReplyDto::BufferConfig(BufferConfigReceipt {
            config: Some(Some(dto_from_storage(&storage_cfg))),
            op_kind: BufferConfigOpKind::Set,
            table: op.set_buffer_config.clone(),
            repo: op.repo.clone(),
        }))
    }

    pub(super) async fn handle_alter_buffer_config(
        &self,
        op: &crate::query::admin::AlterBufferConfigOp,
    ) -> Result<QueryResult, BatchError> {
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

        let held = NameHeld::observe(
            &self.actor,
            self.live_repo(&op.repo),
            &op.alter_buffer_config,
        );
        self.shamir
            .authorize_access(
                &self.actor,
                &ResourcePath::table(
                    self.db_name.clone(),
                    op.repo.clone(),
                    op.alter_buffer_config.clone(),
                ),
                Action::Manage,
            )
            .await
            .map_err(err_access)?;
        let db = self
            .shamir
            .get_db(&self.db_name)
            .ok_or_else(|| err(format!("Database '{}' not found", self.db_name)))?;
        let table = db
            .get_table(&op.repo, &op.alter_buffer_config)
            .await
            .map_err(|e| err(e.to_string()))?;
        held.require(self.live_repo(&op.repo), &op.alter_buffer_config)?;
        let patch = op.patch.clone();
        refuse_ineffective_change(&table, patch.flush_interval_ms, patch.flush_batch_size).await?;
        let updated = table
            .alter_buffer_config(|c| apply_patch(c, &patch))
            .await
            .map_err(|e| err(e.to_string()))?;
        admin_typed_result(TypedReplyDto::BufferConfig(BufferConfigReceipt {
            config: Some(Some(dto_from_storage(&updated))),
            op_kind: BufferConfigOpKind::Alter,
            table: op.alter_buffer_config.clone(),
            repo: op.repo.clone(),
        }))
    }
}
