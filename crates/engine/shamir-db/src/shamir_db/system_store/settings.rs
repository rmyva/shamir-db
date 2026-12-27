use shamir_collections::TFxSet;
use shamir_storage::types::Repo;
use shamir_types::types::common::new_map;
use shamir_types::types::value::QueryValue;

use crate::engine::table::TableManager;
use crate::{DbError, DbResult};

use super::store::{
    dval_from_qv, dval_map1, TABLE_PUBLICATIONS, TABLE_REPLICATION_PROFILES, TABLE_ROLES,
    TABLE_SCHEMA_MIGRATION_EVENTS, TABLE_SETTINGS, TABLE_SUBSCRIPTIONS, TABLE_USERS,
};
use super::SystemStore;

/// Bookkeeping of drops, each a list under one settings key: data still to be
/// removed from disk, dropped tables a journal may still carry (a key per
/// repository under `dropped_tables`), and repositories whose table rows are
/// still to be removed.
pub(in crate::shamir_db) const PENDING_REMOVALS: &str = "pending_removals";
pub(in crate::shamir_db) const DROPPED_TABLES: &str = "dropped_tables";
pub(in crate::shamir_db) const DROPPED_ROWS: &str = "dropped_rows";
/// The database or repository rename under way.
pub(in crate::shamir_db) const PENDING_RENAMES: &str = "pending_renames";

impl SystemStore {
    pub(crate) async fn load_invocation_settings(
        &self,
    ) -> DbResult<(Option<QueryValue>, Option<QueryValue>)> {
        #[cfg(test)]
        self.invocation_settings_reads
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let table = self.table(TABLE_SETTINGS).await?;
        let refs = crate::types::common::new_map();
        let ctx = table.info_store_read_view().filter_context(&refs).await?;
        // Un-interned `key` = the settings table never had a row — absent.
        let Some(key_target) = SystemStore::field_target_opt(&table, "key").await? else {
            return Ok((None, None));
        };
        let query = crate::query::read::ReadQuery::new(TABLE_SETTINGS).filter(
            crate::query::filter::Filter::Or {
                filters: ["root_meta", "fn_namespace_meta"]
                    .iter()
                    .map(|key| crate::query::filter::Filter::Eq {
                        field: key_target.clone(),
                        value: crate::query::filter::FilterValue::String((*key).to_string()),
                    })
                    .collect(),
            },
        );
        let result = table.read(&query, &ctx).await?;
        if !result.corrupt_records.is_empty() {
            return Err(crate::DbError::Internal(
                "corrupt settings catalogue".to_string(),
            ));
        }
        let mut root = None;
        let mut namespace = None;
        for record in result.records {
            let key = record.get_value_owned("key");
            match key.as_ref().and_then(QueryValue::as_str) {
                Some("root_meta") if root.is_none() => root = record.get_value_owned("value"),
                Some("fn_namespace_meta") if namespace.is_none() => {
                    namespace = record.get_value_owned("value");
                }
                _ => {}
            }
        }
        Ok((root, namespace))
    }
    /// Save a setting.
    pub async fn save_setting(&self, key: &str, value: &QueryValue) -> DbResult<()> {
        let table = self.table(TABLE_SETTINGS).await?;
        let mut rec_m = new_map();
        rec_m.insert("key".to_string(), QueryValue::Str(key.to_string()));
        rec_m.insert("value".to_string(), value.clone());
        let op = crate::query::write::SetOp {
            set: crate::query::TableRef::new(TABLE_SETTINGS),
            key: dval_map1(self, &table, "key", QueryValue::Str(key.to_string())).await?,
            value: dval_from_qv(self, &table, &QueryValue::Map(rec_m)).await?,
        };
        self.set_via_implicit_tx(&table, &op).await?;
        self.persist_table_interner(&table, None).await?;
        Ok(())
    }

    /// Load a setting.
    pub async fn load_setting(&self, key: &str) -> DbResult<Option<QueryValue>> {
        #[cfg(test)]
        self.invocation_settings_reads
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let table = self.table(TABLE_SETTINGS).await?;
        let refs = crate::types::common::new_map();
        let ctx = table.info_store_read_view().filter_context(&refs).await?;
        let Some(key_target) = SystemStore::field_target_opt(&table, "key").await? else {
            return Ok(None);
        };
        let query = crate::query::read::ReadQuery::new(TABLE_SETTINGS).filter(
            crate::query::filter::Filter::Eq {
                field: key_target,
                value: crate::query::filter::FilterValue::String(key.to_string()),
            },
        );
        let result = table.read(&query, &ctx).await?;
        if !result.corrupt_records.is_empty() {
            return Err(crate::DbError::Internal(format!(
                "corrupt setting {key} catalogue: {} corrupt records",
                result.corrupt_records.len()
            )));
        }
        Ok(result
            .records
            .into_iter()
            .next()
            .and_then(|r| r.get_value_owned("value")))
    }

    pub(in crate::shamir_db) async fn load_drop_list(
        &self,
        key: &str,
    ) -> DbResult<Vec<QueryValue>> {
        Ok(self
            .load_setting(key)
            .await?
            .as_ref()
            .and_then(QueryValue::as_array)
            .cloned()
            .unwrap_or_default())
    }

    /// Durable before it returns; an empty list leaves no record. It bypasses
    /// the DDL fault seams: it is bookkeeping beside the catalogue write it
    /// protects.
    pub(in crate::shamir_db) async fn save_drop_list(
        &self,
        key: &str,
        items: Vec<QueryValue>,
    ) -> DbResult<()> {
        let table = self.table(TABLE_SETTINGS).await?;
        if items.is_empty() {
            let op = crate::query::write::DeleteOp {
                delete_from: crate::query::TableRef::new(TABLE_SETTINGS),
                where_clause: crate::query::filter::Filter::Eq {
                    field: SystemStore::field_target(&table, "key").await?,
                    value: crate::query::filter::FilterValue::String(key.to_string()),
                },
                select: None,
                expected_version: None,
            };
            self.delete_via_implicit_tx(&table, &op).await?;
        } else {
            self.save_setting(key, &QueryValue::List(items)).await?;
        }
        self.system_repo()?.sync_wal().await?;
        table.data_store_read_view().flush().await
    }

    // Users & Roles (tables ready, API to be implemented)

    /// Get the users table manager.
    pub async fn users_table(&self) -> DbResult<TableManager> {
        self.table(TABLE_USERS).await
    }

    /// Get the roles table manager.
    pub async fn roles_table(&self) -> DbResult<TableManager> {
        self.table(TABLE_ROLES).await
    }

    // Replication catalogue (386-a) — profiles / publications / subscriptions

    /// Get the replication-profiles table manager.
    pub async fn replication_profiles_table(&self) -> DbResult<TableManager> {
        self.table(TABLE_REPLICATION_PROFILES).await
    }

    /// Get the publications table manager.
    pub async fn publications_table(&self) -> DbResult<TableManager> {
        self.table(TABLE_PUBLICATIONS).await
    }

    /// Get the subscriptions table manager.
    pub async fn subscriptions_table(&self) -> DbResult<TableManager> {
        self.table(TABLE_SUBSCRIPTIONS).await
    }

    // Function catalogue (slice 4)
}

/// Fixed field spellings per system table. Minted once under admission when
/// the system store opens (fresh OR reopened persistent store) so the
/// lookup-only read paths (`field_target`, `load_database`, cascade drop)
/// never see an un-interned fixed spelling, even with zero rows written.
const SYSTEM_TABLE_FIELDS: &[(&str, &[&str])] = &[
    (
        super::store::TABLE_DATABASES,
        &["name", "db_name", "repo_name", "table_name", "identity"],
    ),
    (super::store::TABLE_REPOSITORIES, &["db_name", "repo_name"]),
    (
        super::store::TABLE_TABLES,
        &["db_name", "repo_name", "table_name"],
    ),
    (super::store::TABLE_SETTINGS, &["key"]),
    (super::store::TABLE_USERS, &["name"]),
    (super::store::TABLE_ROLES, &["name"]),
    (super::store::TABLE_FUNCTIONS, &["name"]),
    (super::store::TABLE_GROUPS, &["name", "group_id"]),
    (super::store::TABLE_VALIDATORS, &["name"]),
    (super::store::TABLE_FUNCTION_FOLDERS, &["path"]),
    (super::store::TABLE_REPLICATION_PROFILES, &["name"]),
    (super::store::TABLE_PUBLICATIONS, &["name"]),
    (super::store::TABLE_SUBSCRIPTIONS, &["name"]),
    (
        super::store::TABLE_SCHEMA_MIGRATION_EVENTS,
        &["record_key", "database_identity", "generation"],
    ),
];

/// One bare field name as an internable document (a map key is interned
/// recursively by `intern_query_value_admitted`).
fn field_name_doc(name: &str) -> QueryValue {
    let mut m = new_map();
    m.insert(name.to_string(), QueryValue::Null);
    QueryValue::Map(m)
}

impl SystemStore {
    /// Mint every fixed system field spelling under one shared admission
    /// (FK1 §A lane fkp5) and persist the shared dictionary once.
    /// Idempotent: already-interned names re-intern as no-ops, so reopen of a
    /// persistent store is safe.
    pub(super) async fn mint_fixed_system_fields(&self) -> DbResult<()> {
        let repo = self.system_repo()?;
        let backing = repo.seed_backing_repo();
        let mut existing = TFxSet::default();
        for store in backing.stores_list().await? {
            existing.insert(store);
        }
        // Cold table opens take repository admission themselves: resolve every
        // table BEFORE holding this admission (the order every other catalogue
        // writer uses), or the open waits on the permit held here.
        for &(table_name, _) in SYSTEM_TABLE_FIELDS {
            if matches!(
                table_name,
                TABLE_ROLES | TABLE_REPLICATION_PROFILES | TABLE_PUBLICATIONS
            ) {
                let stores = repo.table_stores(table_name);
                if !stores.is_empty() && stores.iter().all(|name| !existing.contains(name)) {
                    continue;
                }
            }
            self.table(table_name).await?;
        }
        // The shared dictionary is one per repository (the repo interner is
        // handed to every cold table open, see `catalog_access.rs`), so ALL
        // spellings mint through this one already-opened handle under ONE
        // admission, followed by ONE persist.
        let table = self.table(TABLE_SCHEMA_MIGRATION_EVENTS).await?;
        let permit = repo
            .write_domain()
            .admit()
            .await
            .map_err(|e| DbError::Internal(e.to_string()))?;
        for (_, fields) in SYSTEM_TABLE_FIELDS {
            for field in *fields {
                table
                    .intern_query_value_admitted(&permit, &field_name_doc(field))
                    .await?;
            }
        }
        table.persist_interner_admitted(&permit).await?;
        Ok(())
    }
}
