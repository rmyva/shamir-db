//! Admin handler: DescribeTable.

use crate::access::{Action, ResourcePath};
use crate::query::admin::DescribeTableOp;
use crate::query::batch::BatchError;
use crate::query::read::QueryResult;
use crate::shamir_db::shamir_db::schema_management::{SCHEMA_FIELD, SCHEMA_VERSION_FIELD};
use crate::types::value::QueryValue;
use shamir_query_types::admin::Retention;
use shamir_query_types::read::receipts::{
    DescribeTableReceipt, SchemaIndexEntry, TypedReplyDto, ValidatorBindingDto,
};
use shamir_types::core::interner::InternerKey;

use super::admin_dispatch::ShamirAdminExecutor;
use super::helpers::{admin_typed_result, dto_from_storage, index2_kind};
use super::schema_codec::dto_list_from_catalogue;
use super::scope_pin::NameHeld;

fn err_code(code: &str, msg: impl Into<String>) -> BatchError {
    BatchError::QueryError {
        alias: String::new(),
        message: msg.into(),
        code: Some(code.to_string()),
    }
}

/// A table-scoped introspection refusal that is IDENTICAL for an absent
/// table and an existing-but-closed one, so a guest cannot distinguish
/// them (read-refusal parity).
fn err_table_unavailable() -> BatchError {
    err_code("unknown_table", "table is unavailable")
}

fn err(msg: impl Into<String>) -> BatchError {
    BatchError::QueryError {
        alias: String::new(),
        message: msg.into(),
        code: None,
    }
}

impl ShamirAdminExecutor {
    pub(super) async fn handle_describe_table(
        &self,
        op: &DescribeTableOp,
    ) -> Result<QueryResult, BatchError> {
        let table = &op.describe_table;
        let repo = &op.repo;
        let db = &self.db_name;

        // Authz: Action::Read on the table (introspection).
        let held = NameHeld::observe(&self.actor, self.live_repo(repo), table);
        self.shamir
            .authorize_access(
                &self.actor,
                &ResourcePath::table(db.clone(), repo.clone(), table.clone()),
                Action::Read,
            )
            .await
            .map_err(|_| err_table_unavailable())?;

        // ── 1. Schema ────────────────────────────────────────────────
        let rec = self
            .shamir
            .system_store()
            .load_table_record(db, repo, table)
            .await
            .map_err(|e| err_code("internal_error", e.to_string()))?
            .ok_or_else(err_table_unavailable)?;

        let interner_mgr = self
            .shamir
            .resolve_repo_interner(db, repo)
            .await
            .map_err(|e| err_code("internal_error", e.to_string()))?;
        let interner = interner_mgr
            .get()
            .await
            .map_err(|e| err_code("internal_error", e.to_string()))?;

        let schema_dto = match rec.get(SCHEMA_FIELD) {
            Some(qv) if !matches!(qv, QueryValue::Null) => {
                dto_list_from_catalogue(qv, interner).map_err(|e| err_code("bad_schema", e))?
            }
            _ => Vec::new(),
        };
        let schema_version = rec
            .get(SCHEMA_VERSION_FIELD)
            .and_then(|v| v.as_i64())
            .unwrap_or(0);

        // ── 2. Indexes ───────────────────────────────────────────────
        let db_inst = self
            .shamir
            .get_db(db)
            .ok_or_else(|| err(format!("Database '{}' not found", db)))?;
        let tm = db_inst
            .get_table(repo, table)
            .await
            .map_err(|e| err(e.to_string()))?;

        let mut indexes: Vec<SchemaIndexEntry> = Vec::new();
        for def in tm.index_definitions() {
            let name = interner
                .get_str(&InternerKey::new(def.name_interned))
                .map(|arc| arc.to_string())
                .unwrap_or_else(|| def.name_interned.to_string());
            indexes.push(SchemaIndexEntry {
                name,
                unique: false,
                // Legacy btree entries carry no kind member.
                kind: None,
            });
        }
        for def in tm.unique_index_definitions() {
            let name = interner
                .get_str(&InternerKey::new(def.name_interned))
                .map(|arc| arc.to_string())
                .unwrap_or_else(|| def.name_interned.to_string());
            indexes.push(SchemaIndexEntry {
                name,
                unique: true,
                kind: None,
            });
        }
        for def in tm.sorted_index_definitions() {
            let name = interner
                .get_str(&InternerKey::new(def.name_interned))
                .map(|arc| arc.to_string())
                .unwrap_or_else(|| def.name_interned.to_string());
            indexes.push(SchemaIndexEntry {
                name,
                unique: false,
                kind: Some("sorted".to_owned()),
            });
        }
        for desc in tm.index2_descriptors().await {
            let (kind, unique) = index2_kind(&desc.kind);
            let kind = match kind {
                QueryValue::Str(label) => Some(label),
                _ => None,
            };
            indexes.push(SchemaIndexEntry {
                name: desc.name,
                unique,
                kind,
            });
        }

        // ── 3. Validators ────────────────────────────────────────────
        let bindings = self
            .shamir
            .list_validator_bindings(db, repo, table)
            .await
            .map_err(|e| err(e.to_string()))?;
        let validators: Vec<ValidatorBindingDto> = bindings
            .iter()
            .map(|b| ValidatorBindingDto {
                validator_id: b.validator_id.to_string(),
                priority: b.priority,
            })
            .collect();

        // ── 4. Retention ─────────────────────────────────────────────
        let retention = {
            let repo_instance = db_inst.get_repo(repo);
            let token = crate::engine::table::table_token_for(table);
            match repo_instance.and_then(|r| {
                r.per_table_mvcc()
                    .get_sync(&token)
                    .map(|arc| std::sync::Arc::clone(&arc))
            }) {
                Some(mvcc) => {
                    let r = mvcc.retention();
                    Some(Some(Retention {
                        max_age_secs: r.max_age_secs,
                        max_count: r.max_count,
                        min_count: r.min_count,
                    }))
                }
                None => Some(None),
            }
        };

        // ── 5. Buffer config ─────────────────────────────────────────
        let buffer = match tm
            .get_buffer_config()
            .await
            .map_err(|e| err(e.to_string()))?
        {
            Some(c) => Some(Some(dto_from_storage(&c))),
            None => Some(None),
        };

        // ── 6. Access meta (owner / mode / group) ────────────────────
        let meta = self
            .shamir
            .resource_meta(&ResourcePath::table(
                db.clone(),
                repo.clone(),
                table.clone(),
            ))
            .await
            .map_err(|e| err(e.to_string()))?;
        let owner = match &meta.owner {
            crate::access::Actor::System => Some(Some("System".to_string())),
            // `Admin` and `User` both carry a real principal64 owner id
            // (`Admin` is real ownership, not the anonymous System id); they
            // render identically here. In practice `meta.owner` comes from
            // `from_record`→`from_owner_id`, which never produces `Admin`
            // (admin-ness is a live session property, never persisted) — the
            // arm exists only for exhaustiveness.
            crate::access::Actor::Admin(id) | crate::access::Actor::User(id) => {
                Some(Some(id.to_string()))
            }
        };
        let group = match meta.group {
            Some(g) => Some(Some(g.to_string())),
            None => Some(None),
        };
        let mode = Some(Some(meta.mode as u32));

        // Everything above was read by name.
        held.require(self.live_repo(repo), table)?;
        // Names above came from the live repo: it must be the declared one.
        self.pinned
            .require_live(self.shamir.get_db(db).as_ref(), repo)?;

        // ── Compose final response ───────────────────────────────────
        admin_typed_result(TypedReplyDto::DescribeTable(DescribeTableReceipt {
            table: table.clone(),
            repo: repo.clone(),
            schema: schema_dto,
            schema_version: schema_version as u64,
            indexes,
            validators,
            retention,
            buffer,
            owner,
            group,
            mode,
        }))
    }
}
