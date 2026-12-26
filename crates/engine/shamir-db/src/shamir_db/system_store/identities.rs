use std::sync::Arc;

use shamir_collections::TFxMap;
use shamir_types::access::{Actor, ResourceMeta};
use shamir_types::types::common::new_map;
use shamir_types::types::value::QueryValue;

use crate::{DbError, DbResult};

use super::store::{
    dval_from_qv, dval_map1, record_idmsgpack, TABLE_FUNCTIONS, TABLE_GROUPS, TABLE_USERS,
};
use super::SystemStore;

type FunctionMetadata = TFxMap<String, QueryValue>;

fn function_service(record: &QueryValue) -> QueryValue {
    let mut service = new_map();
    if let QueryValue::Map(fields) = record {
        for (key, value) in fields.iter() {
            if !matches!(key.as_str(), "wasm_b64" | "source") {
                service.insert(key.clone(), value.clone());
            }
        }
    }
    QueryValue::Map(service)
}

impl SystemStore {
    /// Called at open or with the rebuild mutex held after invalidation.
    pub(super) async fn rebuild_function_metadata(&self) -> DbResult<Arc<FunctionMetadata>> {
        let mut metadata = FunctionMetadata::default();
        for record in self.scan_function_rows().await? {
            let Some(name) = record.get("name").and_then(QueryValue::as_str) else {
                continue;
            };
            // Match load_function's first row for duplicate names.
            metadata
                .entry(name.to_owned())
                .or_insert_with(|| function_service(&record));
        }
        let snapshot = Arc::new(metadata);
        self.function_metadata.store(Some(Arc::clone(&snapshot)));
        Ok(snapshot)
    }

    async fn function_snapshot(&self) -> DbResult<Arc<FunctionMetadata>> {
        if let Some(snapshot) = self.function_metadata.load_full() {
            return Ok(snapshot);
        }
        let _guard = self.function_metadata_rebuild.lock().await;
        // Only boot and writers may read payloads. A failed recovery (or a
        // panicked writer) is not an authoritative empty catalogue.
        self.function_metadata
            .load_full()
            .ok_or_else(|| DbError::Internal("function catalogue metadata unavailable".into()))
    }

    async fn publish_function_change(
        &self,
        previous: Option<Arc<FunctionMetadata>>,
        name: &str,
        record: Option<&QueryValue>,
    ) -> DbResult<()> {
        let name_mismatch =
            record.is_some_and(|row| row.get("name").and_then(QueryValue::as_str) != Some(name));
        let Some(mut snapshot) = previous.filter(|_| !name_mismatch) else {
            self.rebuild_function_metadata().await?;
            return Ok(());
        };
        let metadata = Arc::make_mut(&mut snapshot);
        if let Some(record) = record {
            metadata.insert(name.to_owned(), function_service(record));
        } else {
            metadata.remove(name);
        }
        self.function_metadata.store(Some(snapshot));
        Ok(())
    }

    #[cfg(test)]
    pub(crate) fn invalidate_function_metadata_for_test(&self) {
        self.function_metadata.store(None);
    }

    #[cfg(test)]
    pub(crate) fn reset_function_catalogue_reads(&self) {
        self.function_catalogue_reads
            .store(0, std::sync::atomic::Ordering::SeqCst);
    }

    #[cfg(test)]
    pub(crate) fn function_catalogue_read_count(&self) -> usize {
        self.function_catalogue_reads
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    #[cfg(test)]
    pub(crate) fn count_function_catalogue_read(&self) {
        self.function_catalogue_reads
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }

    #[cfg(test)]
    pub(crate) fn count_function_catalogue_bytes(&self, bytes: usize) {
        self.function_catalogue_bytes
            .fetch_add(bytes, std::sync::atomic::Ordering::SeqCst);
    }

    #[cfg(test)]
    pub(crate) fn function_catalogue_byte_count(&self) -> usize {
        self.function_catalogue_bytes
            .load(std::sync::atomic::Ordering::SeqCst)
    }

    #[cfg(test)]
    fn count_function_row(&self, value: &QueryValue) {
        self.count_function_catalogue_bytes(rmp_serde::to_vec(value).expect("encode row").len());
    }

    pub(crate) async fn load_function_service(&self, name: &str) -> DbResult<Option<QueryValue>> {
        #[cfg(test)]
        self.count_function_catalogue_read();
        let snapshot = self.function_snapshot().await?;
        let row = snapshot.get(name);
        #[cfg(test)]
        if let Some(value) = row {
            self.count_function_row(value);
        }
        Ok(row.cloned())
    }

    pub(crate) async fn load_function_services(&self) -> DbResult<Vec<QueryValue>> {
        #[cfg(test)]
        self.count_function_catalogue_read();
        let snapshot = self.function_snapshot().await?;
        let rows = snapshot.values();
        #[cfg(test)]
        let rows = rows.inspect(|value| self.count_function_row(value));
        Ok(rows.cloned().collect())
    }

    /// Persist a complete function catalogue entry. Replaces any existing
    /// record keyed by `name`, dropping fields omitted from `record`.
    /// Injects `owner`/`group`/`mode` from `meta` into the record.
    pub async fn save_function(
        &self,
        name: &str,
        record: &QueryValue,
        meta: &ResourceMeta,
    ) -> DbResult<()> {
        let mut rec = record.clone();
        meta.inject_into(&mut rec);
        self.mutate_function(name, Some(rec)).await
    }

    pub(super) async fn replace_function_record(
        &self,
        name: &str,
        record: &QueryValue,
    ) -> DbResult<()> {
        self.mutate_function(name, Some(record.clone())).await
    }

    /// Remove a function catalogue entry by name.
    pub async fn remove_function(&self, name: &str) -> DbResult<()> {
        self.mutate_function(name, None).await
    }

    async fn mutate_function(&self, name: &str, record: Option<QueryValue>) -> DbResult<()> {
        // Cancellation while queued writes nothing. Once admitted, the task
        // owns serialization through commit, durability and publication.
        let guard = self.function_metadata_rebuild.clone().lock_owned().await;
        self.catalogue_write_fault_gate()?;
        let store = self.clone();
        let name = name.to_owned();
        tokio::spawn(async move {
            let _guard = guard;
            let previous = store.function_metadata.swap(None);
            let result = match &record {
                Some(row) => store.persist_function_row(&name, row).await,
                None => store.delete_function_row(&name).await,
            };
            if let Err(write_error) = result {
                // The durability tail can fail after commit. Never restore
                // old permissions on the assumption that nothing changed.
                if let Err(recovery_error) = store.rebuild_function_metadata().await {
                    log::error!("function metadata recovery failed: {recovery_error}");
                }
                return Err(write_error);
            }
            store
                .publish_function_change(previous, &name, record.as_ref())
                .await
        })
        .await
        .map_err(|error| DbError::Internal(format!("function catalogue writer: {error}")))?
    }

    async fn persist_function_row(&self, name: &str, record: &QueryValue) -> DbResult<()> {
        let table = self.table(TABLE_FUNCTIONS).await?;
        // First-ever save: no prior row exists (and `name` is un-interned),
        // so the replace's DELETE half is skipped entirely.
        let delete = if table
            .info_store_read_view()
            .interned_field_id("name")
            .await?
            .is_none()
        {
            None
        } else {
            Some(crate::query::write::DeleteOp {
                delete_from: crate::query::TableRef::new(TABLE_FUNCTIONS),
                where_clause: crate::query::filter::Filter::Eq {
                    field: SystemStore::field_target(&table, "name").await?,
                    value: crate::query::filter::FilterValue::String(name.to_string()),
                },
                select: None,
                expected_version: None,
            })
        };
        let insert = crate::query::write::InsertOp {
            insert_into: crate::query::TableRef::new(TABLE_FUNCTIONS),
            records_idmsgpack: vec![record_idmsgpack(self, &table, record).await?],
            select: None,
            on_conflict: None,
        };
        let repo = self.system_repo()?;
        let owned_table = table.clone();
        repo.run_implicit_batch_tx(Actor::System, "replace_function", move |tx| {
            Box::pin(async move {
                let refs = crate::types::common::new_map();
                let ctx = owned_table
                    .info_store_read_view()
                    .filter_context(&refs)
                    .await?;
                if let Some(delete) = &delete {
                    owned_table
                        .execute_delete_tx(delete, &ctx, tx, None, &Actor::System, 0)
                        .await?;
                }
                owned_table
                    .execute_insert_tx(&insert, tx, false, None, &Actor::System, 0)
                    .await
            })
        })
        .await
        .map_err(|e| DbError::Internal(e.to_string()))?;
        self.persist_table_interner(&table, None).await?;
        self.flush_system_repo_durable(&table).await
    }

    async fn delete_function_row(&self, name: &str) -> DbResult<()> {
        let table = self.table(TABLE_FUNCTIONS).await?;
        // Never-written catalogue: nothing matches — absent, not an error.
        if table
            .info_store_read_view()
            .interned_field_id("name")
            .await?
            .is_none()
        {
            return Ok(());
        }
        let op = crate::query::write::DeleteOp {
            delete_from: crate::query::TableRef::new(TABLE_FUNCTIONS),
            where_clause: crate::query::filter::Filter::Eq {
                field: SystemStore::field_target(&table, "name").await?,
                value: crate::query::filter::FilterValue::String(name.to_string()),
            },
            select: None,
            expected_version: None,
        };
        self.delete_via_implicit_tx(&table, &op).await?;
        // Durable DDL — sync_wal + flush via shared helper.
        self.flush_system_repo_durable(&table).await
    }

    /// Load every persisted user record (including `password_hash` —
    /// callers that surface these must strip secret fields themselves).
    pub async fn load_users(&self) -> DbResult<Vec<QueryValue>> {
        let table = self.table(TABLE_USERS).await?;
        let refs = crate::types::common::new_map();
        let ctx = table.info_store_read_view().filter_context(&refs).await?;
        let query = crate::query::read::ReadQuery::new(TABLE_USERS);
        let result = table.read(&query, &ctx).await?;
        Ok(result
            .records
            .into_iter()
            .map(|r| r.as_value().into_owned())
            .collect())
    }

    /// Load every persisted function catalogue record.
    pub async fn load_functions(&self) -> DbResult<Vec<QueryValue>> {
        let _guard = self.function_metadata_rebuild.lock().await;
        self.scan_function_rows().await
    }

    async fn scan_function_rows(&self) -> DbResult<Vec<QueryValue>> {
        #[cfg(test)]
        self.count_function_catalogue_read();
        let table = self.table(TABLE_FUNCTIONS).await?;
        let refs = crate::types::common::new_map();
        let ctx = table.info_store_read_view().filter_context(&refs).await?;
        let query = crate::query::read::ReadQuery::new(TABLE_FUNCTIONS);
        let result = table.read(&query, &ctx).await?;
        if !result.corrupt_records.is_empty() {
            return Err(DbError::Internal(format!(
                "corrupt function catalogue: {} unreadable record(s)",
                result.corrupt_records.len()
            )));
        }
        let rows = result
            .records
            .into_iter()
            .map(|r| r.as_value().into_owned());
        #[cfg(test)]
        let rows = rows.inspect(|value| self.count_function_row(value));
        Ok(rows.collect())
    }

    /// Load a single function catalogue record by name.
    pub async fn load_function(&self, name: &str) -> DbResult<Option<QueryValue>> {
        // A cancelled DDL caller may have released its per-name lock
        // while its owned writer is still committing.
        let _guard = self.function_metadata_rebuild.lock().await;
        #[cfg(test)]
        self.count_function_catalogue_read();
        let table = self.table(TABLE_FUNCTIONS).await?;
        // Never-written catalogue: nothing matches — absent, not an error.
        if table
            .info_store_read_view()
            .interned_field_id("name")
            .await?
            .is_none()
        {
            return Ok(None);
        }
        let refs = crate::types::common::new_map();
        let ctx = table.info_store_read_view().filter_context(&refs).await?;
        let query = crate::query::read::ReadQuery::new(TABLE_FUNCTIONS).filter(
            crate::query::filter::Filter::Eq {
                field: SystemStore::field_target(&table, "name").await?,
                value: crate::query::filter::FilterValue::String(name.to_string()),
            },
        );
        let result = table.read(&query, &ctx).await?;
        if !result.corrupt_records.is_empty() {
            return Err(DbError::Internal(format!(
                "corrupt function catalogue: {} unreadable record(s)",
                result.corrupt_records.len()
            )));
        }
        let row = result
            .records
            .into_iter()
            .next()
            .map(|r| r.as_value().into_owned());
        #[cfg(test)]
        if let Some(value) = &row {
            self.count_function_row(value);
        }
        Ok(row)
    }

    // Groups store (P3 metadata plates)

    /// Persist a group record. `group_id` is allocated by the caller
    /// (see [`ShamirDb::create_group`]). `owner` is the persist-friendly
    /// `Actor::to_owner_id()` encoding of the group's owner (task #552) —
    /// callers doing a read-modify-write (`add_group_member`/
    /// `remove_group_member` below, and `access_control.rs`'s
    /// `rename_group_as`) must thread the EXISTING record's owner through
    /// unchanged; only `create_group_as` and the `Group` `set_resource_meta`
    /// write arm intentionally set a NEW owner.
    pub async fn save_group(
        &self,
        group_id: u64,
        name: &str,
        members: &[u64],
        owner: u64,
    ) -> DbResult<()> {
        let _guard = self.group_names_rebuild.lock().await;
        let previous = self.group_names.swap(None);
        let name_unchanged = previous
            .as_ref()
            .and_then(|snapshot| snapshot.by_id.get(&group_id))
            .is_some_and(|old_name| old_name == name);
        self.catalogue_write_fault_gate()?;
        let members_list: Vec<QueryValue> =
            members.iter().map(|&m| QueryValue::Int(m as i64)).collect();
        let mut m = new_map();
        m.insert("group_id".to_string(), QueryValue::Int(group_id as i64));
        m.insert("name".to_string(), QueryValue::Str(name.to_string()));
        m.insert("members".to_string(), QueryValue::List(members_list));
        m.insert("owner".to_string(), QueryValue::Int(owner as i64));
        let record = QueryValue::Map(m);
        let table = self.table(TABLE_GROUPS).await?;
        let op = crate::query::write::SetOp {
            set: crate::query::TableRef::new(TABLE_GROUPS),
            key: dval_map1(self, &table, "group_id", QueryValue::Int(group_id as i64)).await?,
            value: dval_from_qv(self, &table, &record).await?,
        };
        self.set_via_implicit_tx(&table, &op).await?;
        self.persist_table_interner(&table, None).await?;
        self.flush_system_repo_durable(&table).await?;
        if name_unchanged {
            self.group_names.store(previous);
        } else {
            self.rebuild_group_names_locked().await;
        }
        Ok(())
    }

    /// Load all group records.
    pub async fn load_groups(&self) -> DbResult<Vec<QueryValue>> {
        #[cfg(test)]
        self.count_full_catalogue_load();
        let table = self.table(TABLE_GROUPS).await?;
        let refs = crate::types::common::new_map();
        let ctx = table.info_store_read_view().filter_context(&refs).await?;
        let query = crate::query::read::ReadQuery::new(TABLE_GROUPS);
        let result = table.read(&query, &ctx).await?;
        if !result.corrupt_records.is_empty() {
            return Err(DbError::Internal(format!(
                "corrupt group catalogue: {} unreadable record(s)",
                result.corrupt_records.len()
            )));
        }
        Ok(result
            .records
            .into_iter()
            .map(|r| r.as_value().into_owned())
            .collect())
    }

    /// Load a single group record by id.
    pub async fn load_group(&self, group_id: u64) -> DbResult<Option<QueryValue>> {
        let table = self.table(TABLE_GROUPS).await?;
        // Never-written catalogue: nothing matches — absent, not an error.
        if table
            .info_store_read_view()
            .interned_field_id("group_id")
            .await?
            .is_none()
        {
            return Ok(None);
        }
        let refs = crate::types::common::new_map();
        let ctx = table.info_store_read_view().filter_context(&refs).await?;
        let query = crate::query::read::ReadQuery::new(TABLE_GROUPS).filter(
            crate::query::filter::Filter::Eq {
                field: SystemStore::field_target(&table, "group_id").await?,
                value: crate::query::filter::FilterValue::Int(group_id as i64),
            },
        );
        let result = table.read(&query, &ctx).await?;
        if !result.corrupt_records.is_empty() {
            return Err(DbError::Internal(format!(
                "corrupt group catalogue while loading group {group_id}: {} unreadable record(s)",
                result.corrupt_records.len()
            )));
        }
        Ok(result
            .records
            .into_iter()
            .next()
            .map(|r| r.as_value().into_owned()))
    }

    /// Add a user to a group. Reads the group, appends the user, and
    /// re-persists. Returns `Ok(())` even if the user was already a member.
    ///
    /// Read-modify-write: threads the existing record's `owner` field
    /// through unchanged (task #552) — adding a member must not touch
    /// ownership.
    pub async fn add_group_member(&self, group_id: u64, user_id: u64) -> DbResult<()> {
        let rec = self
            .load_group(group_id)
            .await?
            .ok_or_else(|| DbError::NotFound(format!("group id {} not found", group_id)))?;
        let mut members: Vec<u64> = rec
            .get("members")
            .and_then(|v| v.as_array())
            .map(|arr| arr.iter().filter_map(|v| v.as_u64()).collect())
            .unwrap_or_default();
        if !members.contains(&user_id) {
            members.push(user_id);
        }
        let name = rec.get("name").and_then(|v| v.as_str()).unwrap_or_default();
        let owner = ResourceMeta::owner_field(&rec)
            .unwrap_or(Actor::System)
            .to_owner_id();
        self.save_group(group_id, name, &members, owner).await
    }

    /// Remove a user from a group. Returns `Ok(())` even if the user was
    /// not a member.
    ///
    /// Read-modify-write: threads the existing record's `owner` field
    /// through unchanged (task #552) — removing a member must not touch
    /// ownership.
    pub async fn remove_group_member(&self, group_id: u64, user_id: u64) -> DbResult<()> {
        let rec = self
            .load_group(group_id)
            .await?
            .ok_or_else(|| DbError::NotFound(format!("group id {} not found", group_id)))?;
        let mut members: Vec<u64> = rec
            .get("members")
            .and_then(|v| v.as_array())
            .map(|arr| arr.iter().filter_map(|v| v.as_u64()).collect())
            .unwrap_or_default();
        members.retain(|&m| m != user_id);
        let name = rec.get("name").and_then(|v| v.as_str()).unwrap_or_default();
        let owner = ResourceMeta::owner_field(&rec)
            .unwrap_or(Actor::System)
            .to_owner_id();
        self.save_group(group_id, name, &members, owner).await
    }

    /// Update a group's owner in place. Reloads the existing `name` +
    /// `members`, then re-persists with the new `owner` — the write path
    /// for the `Group` `set_resource_meta` arm (task #552). Group `mode`
    /// stays fixed/computed (`0o750`); only `owner` is settable this way.
    pub async fn set_group_owner(&self, group_id: u64, owner: u64) -> DbResult<()> {
        let rec = self
            .load_group(group_id)
            .await?
            .ok_or_else(|| DbError::NotFound(format!("group id {} not found", group_id)))?;
        let name = rec
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string();
        let members: Vec<u64> = rec
            .get("members")
            .and_then(|v| v.as_array())
            .map(|arr| arr.iter().filter_map(|v| v.as_u64()).collect())
            .unwrap_or_default();
        self.save_group(group_id, &name, &members, owner).await
    }

    /// Remove a group record by id.
    pub async fn remove_group(&self, group_id: u64) -> DbResult<()> {
        let _guard = self.group_names_rebuild.lock().await;
        self.group_names.store(None);
        self.catalogue_write_fault_gate()?;
        let table = self.table(TABLE_GROUPS).await?;
        // Never-written catalogue: nothing matches — absent, not an error.
        if table
            .info_store_read_view()
            .interned_field_id("group_id")
            .await?
            .is_none()
        {
            return Ok(());
        }
        let op = crate::query::write::DeleteOp {
            delete_from: crate::query::TableRef::new(TABLE_GROUPS),
            where_clause: crate::query::filter::Filter::Eq {
                field: SystemStore::field_target(&table, "group_id").await?,
                value: crate::query::filter::FilterValue::Int(group_id as i64),
            },
            select: None,
            expected_version: None,
        };
        self.delete_via_implicit_tx(&table, &op).await?;
        self.flush_system_repo_durable(&table).await?;
        self.rebuild_group_names_locked().await;
        Ok(())
    }

    // Catalogue lookups for resource_meta resolver
}
