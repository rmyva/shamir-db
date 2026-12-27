//! Admin handler: List.

use crate::access::{Action, ResourcePath};
use crate::query::admin::ListOp;
use crate::query::batch::BatchError;
use crate::query::read::QueryResult;
use crate::types::value::QueryValue;
use shamir_types::mpack;
use shamir_types::types::record_id::RecordId;

use super::admin_dispatch::ShamirAdminExecutor;
use super::helpers::{admin_result, admin_typed_result, index2_kind};
use shamir_query_types::read::receipts::{
    FunctionDirectoryEntry, ListDirectoryReceipt, ListIndexesReceipt, SchemaIndexEntry,
    TypedReplyDto, UserDirectoryEntry, ValidatorDirectoryEntry,
};

impl ShamirAdminExecutor {
    pub(super) async fn handle_list(&self, list_op: &ListOp) -> Result<QueryResult, BatchError> {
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

        match list_op {
            ListOp::Databases => {
                self.shamir
                    .authorize_access(&self.actor, &ResourcePath::Root, Action::List)
                    .await
                    .map_err(err_access)?;
                let dbs = self.shamir.list_dbs();
                Ok(admin_result(mpack!({
                    "databases": @(QueryValue::List(dbs.into_iter().map(QueryValue::Str).collect())),
                })))?
            }
            ListOp::Repos => {
                self.shamir
                    .authorize_access(
                        &self.actor,
                        &ResourcePath::database(self.db_name.clone()),
                        Action::List,
                    )
                    .await
                    .map_err(err_access)?;
                let db = self
                    .shamir
                    .get_db(&self.db_name)
                    .ok_or_else(|| err(format!("Database '{}' not found", self.db_name)))?;
                let repos = db.list_repos();
                Ok(admin_result(mpack!({
                    "repos": @(QueryValue::List(repos.into_iter().map(QueryValue::Str).collect())),
                })))?
            }
            ListOp::Tables { repo } => {
                self.shamir
                    .authorize_access(
                        &self.actor,
                        &ResourcePath::store(self.db_name.clone(), repo.clone()),
                        Action::List,
                    )
                    .await
                    .map_err(err_access)?;
                let db = self
                    .shamir
                    .get_db(&self.db_name)
                    .ok_or_else(|| err(format!("Database '{}' not found", self.db_name)))?;
                let tables = db.list_tables(repo).map_err(|e| err(e.to_string()))?;
                Ok(admin_result(mpack!({
                    "tables": @(QueryValue::List(tables.into_iter().map(QueryValue::Str).collect())),
                    "repo": @(QueryValue::Str(repo.clone())),
                })))?
            }
            ListOp::Users => {
                self.shamir
                    .authorize_access(&self.actor, &ResourcePath::Root, Action::Manage)
                    .await
                    .map_err(err_access)?;
                // Task #559: list users from the injected PrincipalResolver
                // (the real durable directory) instead of Store B's
                // `users_table()`. With no resolver installed there is no
                // live principal source, so this degrades to a typed
                // `not_supported` (mirroring how the user-admin handlers
                // behave without a port) rather than silently returning
                // stale Store-B rows.
                let Some(resolver) = self.shamir.principal_resolver() else {
                    return Err(err_code(
                        "not_supported",
                        "user directory is not configured on this server".to_string(),
                    ));
                };
                let entries: Vec<UserDirectoryEntry> = resolver
                    .list()
                    .into_iter()
                    .map(|p| UserDirectoryEntry {
                        name: p.name,
                        principal64: p.principal64,
                        superuser: p.superuser,
                        database: p.database.map(Some),
                    })
                    .collect();
                admin_typed_result(TypedReplyDto::ListDirectory(ListDirectoryReceipt::Users(
                    entries,
                )))
            }
            ListOp::Indexes { table, repo } => {
                // One answer for a closed table and for a missing one.
                let unavailable = || err_code("unknown_table", "table is unavailable".to_string());
                self.shamir
                    .authorize_access(
                        &self.actor,
                        &ResourcePath::table(self.db_name.clone(), repo.clone(), table.clone()),
                        Action::List,
                    )
                    .await
                    .map_err(|_| unavailable())?;
                let db = self
                    .shamir
                    .get_db(&self.db_name)
                    .ok_or_else(|| err(format!("Database '{}' not found", self.db_name)))?;
                let tm = db.get_table(repo, table).await.map_err(|_| unavailable())?;
                // S5c-X F1 (Round 6): index-name resolution through the engine's
                // read-only interner view — no &Interner escape.
                let names = tm
                    .info_store_read_view()
                    .interner_read_view()
                    .await
                    .map_err(|e| err(e.to_string()))?;

                let mut indexes: Vec<SchemaIndexEntry> = Vec::new();
                for def in tm.index_definitions() {
                    let name = names
                        .get_str(&crate::core::interner::InternerKey::new(def.name_interned))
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
                    let name = names
                        .get_str(&crate::core::interner::InternerKey::new(def.name_interned))
                        .map(|arc| arc.to_string())
                        .unwrap_or_else(|| def.name_interned.to_string());
                    indexes.push(SchemaIndexEntry {
                        name,
                        unique: true,
                        kind: None,
                    });
                }
                for def in tm.sorted_index_definitions() {
                    let name = names
                        .get_str(&crate::core::interner::InternerKey::new(def.name_interned))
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

                admin_typed_result(TypedReplyDto::ListIndexes(ListIndexesReceipt {
                    target: 3,
                    indexes,
                }))
            }
            ListOp::Functions { folder } => {
                self.shamir
                    .authorize_access(&self.actor, &ResourcePath::FunctionNamespace, Action::List)
                    .await
                    .map_err(err_access)?;
                let mut entries = self
                    .shamir
                    .list_functions_with_kind()
                    .await
                    .map_err(|e| err(e.to_string()))?;
                if let Some(prefix) = folder {
                    let prefix_slash = if prefix.ends_with('/') {
                        prefix.clone()
                    } else {
                        format!("{}/", prefix)
                    };
                    entries.retain(|(n, _)| n.starts_with(&prefix_slash));
                }
                let entries: Vec<FunctionDirectoryEntry> = entries
                    .into_iter()
                    .map(|(name, kind)| FunctionDirectoryEntry {
                        name,
                        kind: kind.as_str().to_string(),
                    })
                    .collect();
                admin_typed_result(TypedReplyDto::ListDirectory(
                    ListDirectoryReceipt::Functions(entries),
                ))
            }
            ListOp::Validators => {
                self.shamir
                    .authorize_access(&self.actor, &ResourcePath::FunctionNamespace, Action::List)
                    .await
                    .map_err(err_access)?;
                let entries = self
                    .shamir
                    .list_validators_with_kind()
                    .await
                    .map_err(|e| err(e.to_string()))?;
                let mut rows = Vec::with_capacity(entries.len());
                for (id, name, kind) in &entries {
                    rows.push(ValidatorDirectoryEntry {
                        id: id.to_string(),
                        name: name.clone(),
                        kind: kind.as_str().to_string(),
                        bound_in: self.readable_bindings(id).await,
                    });
                }
                admin_typed_result(TypedReplyDto::ListDirectory(
                    ListDirectoryReceipt::Validators(rows),
                ))
            }
            ListOp::FunctionFolders { parent } => {
                self.shamir
                    .authorize_access(&self.actor, &ResourcePath::FunctionNamespace, Action::List)
                    .await
                    .map_err(err_access)?;
                let mut folders = self
                    .shamir
                    .list_function_folders()
                    .await
                    .map_err(|e| err(e.to_string()))?;
                if let Some(prefix) = parent {
                    let prefix_slash = if prefix.ends_with('/') {
                        prefix.clone()
                    } else {
                        format!("{}/", prefix)
                    };
                    folders.retain(|f| f.starts_with(&prefix_slash));
                }
                admin_typed_result(TypedReplyDto::ListDirectory(
                    ListDirectoryReceipt::FunctionFolders(folders),
                ))
            }
        }
    }

    /// The `db/repo/table` bindings of one validator that the caller may
    /// read; the rest would name tables closed to them.
    async fn readable_bindings(&self, id: &RecordId) -> Vec<String> {
        let mut readable = Vec::new();
        for binding in self.shamir.validators().bound_tables(id) {
            let mut parts = binding.splitn(3, '/');
            let (Some(db), Some(repo), Some(table)) = (parts.next(), parts.next(), parts.next())
            else {
                continue;
            };
            let path = ResourcePath::table(db, repo, table);
            if self
                .shamir
                .authorize_access(&self.actor, &path, Action::Read)
                .await
                .is_ok()
            {
                readable.push(binding);
            }
        }
        readable
    }
}
