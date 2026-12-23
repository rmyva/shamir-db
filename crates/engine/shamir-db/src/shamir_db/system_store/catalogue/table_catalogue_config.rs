use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use shamir_engine::db_instance::replay_to::{DroppedTable, ReplayScope};
use shamir_types::types::record_id::RecordId;

use crate::types::value::QueryValue;
use crate::{DbError, DbResult};

use super::super::settings::{DROPPED_TABLES, PENDING_REMOVALS};
use super::super::SystemStore;

pub(crate) fn table_config_from_catalogue_record(
    name: &str,
    record: &QueryValue,
) -> DbResult<crate::engine::table::TableConfig> {
    let mut config = crate::engine::table::TableConfig::new(name);
    if record.get("enable_indexes").and_then(QueryValue::as_bool) == Some(true) {
        config = config.with_indexes();
    }
    if let Some(value) = record.get("store_id") {
        let raw = value
            .as_str()
            .ok_or_else(|| DbError::Internal("invalid table store_id type".into()))?;
        config = config.with_store_id(
            raw.parse::<RecordId>()
                .map_err(|error| DbError::Internal(format!("invalid table store_id: {error}")))?,
        );
    }
    for (key, field_name) in [
        ("rename_from", "rename_from"),
        ("rename_from_store_id", "rename_from_store_id"),
    ] {
        if let Some(value) = record.get(key) {
            let text = value
                .as_str()
                .ok_or_else(|| DbError::Internal(format!("invalid table {field_name} type")))?;
            if key == "rename_from_store_id" {
                text.parse::<RecordId>().map_err(|error| {
                    DbError::Internal(format!("invalid table rename_from_store_id: {error}"))
                })?;
            }
        }
    }
    Ok(config)
}

/// Catalogue paths of the repository directories recorded for removal. A
/// captured repository listed here was dropped while the backup ran.
pub async fn load_dropped_repo_paths(store: &SystemStore) -> DbResult<BTreeSet<String>> {
    Ok(store
        .load_drop_list(PENDING_REMOVALS)
        .await?
        .iter()
        .filter_map(|item| match item.as_array()?.as_slice() {
            [dir] => dir.as_str().map(str::to_string),
            _ => None,
        })
        .collect())
}

// The settings key of one repository's list.
fn dropped_key(path: &str) -> String {
    format!("{DROPPED_TABLES}:{path}")
}

/// `[name, store id or "", upto]`.
fn encode_dropped(table: &DroppedTable) -> QueryValue {
    let store_id = table.store_id.map(|id| id.to_string()).unwrap_or_default();
    QueryValue::List(vec![
        QueryValue::Str(table.name.clone()),
        QueryValue::Str(store_id),
        QueryValue::Int(table.upto as i64),
    ])
}

fn decode_dropped(value: &QueryValue) -> Option<DroppedTable> {
    let [name, store_id, upto] = value.as_array()?.as_slice() else {
        return None;
    };
    let store_id = match store_id.as_str()? {
        "" => None,
        id => Some(id.parse::<RecordId>().ok()?),
    };
    let upto = match upto {
        QueryValue::Int(version) => u64::try_from(*version).ok()?,
        _ => return None,
    };
    Some(DroppedTable {
        name: name.as_str()?.to_string(),
        store_id,
        upto,
    })
}

impl SystemStore {
    async fn dropped_tables_at(&self, path: &str) -> DbResult<Vec<DroppedTable>> {
        Ok(self
            .load_drop_list(&dropped_key(path))
            .await?
            .iter()
            .filter_map(decode_dropped)
            .collect())
    }

    async fn save_dropped_tables(&self, path: &str, tables: &[DroppedTable]) -> DbResult<()> {
        let items = tables.iter().map(encode_dropped).collect();
        self.save_drop_list(&dropped_key(path), items).await
    }

    // The catalogue form of the path of a repository that keeps files.
    async fn raw_repo_path(&self, (db_name, repo_name): (&str, &str)) -> DbResult<Option<String>> {
        Ok(self
            .load_raw_repositories()
            .await?
            .iter()
            .find(|row| {
                row["db_name"].as_str() == Some(db_name)
                    && row["repo_name"].as_str() == Some(repo_name)
            })
            .and_then(|row| row["path"].as_str().map(str::to_string)))
    }

    /// The dropped-table records of repository `route`.
    pub(in crate::shamir_db) async fn dropped_tables_of(
        &self,
        route: (&str, &str),
    ) -> DbResult<Vec<DroppedTable>> {
        match self.raw_repo_path(route).await? {
            Some(path) => self.dropped_tables_at(&path).await,
            None => Ok(Vec::new()),
        }
    }

    /// The dropped-table records of every repository that has some.
    pub(in crate::shamir_db) async fn dropped_tables_by_repo(
        &self,
    ) -> DbResult<BTreeMap<(String, String), Vec<DroppedTable>>> {
        let mut by_repo = BTreeMap::new();
        for row in self.load_raw_repositories().await? {
            let (Some(db), Some(repo), Some(path)) = (
                row["db_name"].as_str(),
                row["repo_name"].as_str(),
                row["path"].as_str(),
            ) else {
                continue;
            };
            let tables = self.dropped_tables_at(path).await?;
            if !tables.is_empty() {
                by_repo.insert((db.to_string(), repo.to_string()), tables);
            }
        }
        Ok(by_repo)
    }

    /// Remember a table dropped or renamed away in a disk repository: its
    /// journal may still carry it. `Some`: the list changed and now holds so
    /// many. The caller serializes these updates.
    pub(in crate::shamir_db) async fn record_dropped_table(
        &self,
        route: (&str, &str),
        record: &DroppedTable,
    ) -> DbResult<Option<usize>> {
        let Some(path) = self.raw_repo_path(route).await? else {
            return Ok(None);
        };
        let mut tables = self.dropped_tables_at(&path).await?;
        let known = tables
            .iter_mut()
            .find(|old| old.name == record.name && old.store_id == record.store_id);
        match known {
            Some(old) if old.upto >= record.upto => return Ok(None),
            Some(old) => old.upto = record.upto,
            None => tables.push(record.clone()),
        }
        self.save_dropped_tables(&path, &tables).await?;
        Ok(Some(tables.len()))
    }

    /// Forget `gone`. The caller serializes these updates.
    pub(in crate::shamir_db) async fn remove_dropped_tables(
        &self,
        route: (&str, &str),
        gone: &[DroppedTable],
    ) -> DbResult<()> {
        let Some(path) = self.raw_repo_path(route).await? else {
            return Ok(());
        };
        let mut tables = self.dropped_tables_at(&path).await?;
        tables.retain(|table| !gone.contains(table));
        self.save_dropped_tables(&path, &tables).await
    }

    /// The repository of `dir` was dropped: its records go with it.
    pub(in crate::shamir_db) async fn forget_dropped_tables(&self, dir: &Path) -> DbResult<()> {
        let relative = self
            .base_dir
            .as_deref()
            .and_then(|base| dir.strip_prefix(base).ok())
            .filter(|rest| !rest.as_os_str().is_empty());
        let path = match relative {
            Some(rest) => rest
                .components()
                .map(|part| part.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/"),
            None => dir.to_string_lossy().into_owned(),
        };
        if self.dropped_tables_at(&path).await?.is_empty() {
            return Ok(());
        }
        self.save_dropped_tables(&path, &[]).await
    }
}

/// Derive the [`ReplayScope`] of every captured `(db, repo)` key from the
/// system catalogue, exactly the way normal boot does: one `load_tables`
/// pass over the catalogue, decoded by the same
/// `table_config_from_catalogue_record` boot uses (physical store ids,
/// index flag, rename metadata validation). No user store is opened.
///
/// `captured` maps each `(db, repo)` to the manifest's canonical
/// forward-slash repository path. Before any scope is derived, the raw
/// repository catalogue is checked: a captured repository whose raw
/// `path` does not exactly equal the expected path would not relocate to
/// the staged directory on the later swap, so the mismatch fails closed
/// and names the repository. A captured repository with no catalogue row
/// at all is the design's Q9 dropped-after-capture orphan and is
/// tolerated (empty scope).
///
/// Captured keys with zero catalogue table rows map to an empty scope.
/// Ordinary rows of non-captured repositories are ignored. A corrupted
/// row fails closed and names the owning repository: a table row without
/// a table name, or without its `db_name` / `repo_name` route (the
/// catalogue schema has no known rows without them); decoder failures
/// carry the owning `(db, repo)` context.
pub async fn load_replay_scopes(
    store: &SystemStore,
    captured: &BTreeMap<(&str, &str), &str>,
) -> DbResult<BTreeMap<(String, String), ReplayScope>> {
    // Preallocate every captured key (borrowed, no per-row allocation) so
    // repos without table rows still come back with an (empty) scope.
    let mut configs_by_repo: BTreeMap<(&str, &str), Vec<crate::engine::table::TableConfig>> =
        captured
            .keys()
            .copied()
            .map(|key| (key, Vec::new()))
            .collect();
    // Relocation gate: the raw (catalogue-form) repository path of every
    // captured repo must equal the manifest's expected path, or the later
    // swap would not relocate the staged copy.
    for record in store.load_raw_repositories().await? {
        let db = record["db_name"].as_str().ok_or_else(|| {
            DbError::Internal(
                "corrupt repository catalogue: repository row is missing db_name".to_string(),
            )
        })?;
        let repo = record["repo_name"].as_str().ok_or_else(|| {
            DbError::Internal(
                "corrupt repository catalogue: repository row is missing repo_name".to_string(),
            )
        })?;
        if let Some(expected_path) = captured.get(&(db, repo)) {
            let actual_path = record["path"].as_str().ok_or_else(|| {
                DbError::Internal(format!(
                    "repository ('{db}', '{repo}') is captured but its catalogue row has no path"
                ))
            })?;
            if actual_path != *expected_path {
                return Err(DbError::Internal(format!(
                    "repository ('{db}', '{repo}') catalogue path {actual_path:?} does not match the captured path {expected_path:?}"
                )));
            }
        }
    }
    let records = store.load_tables().await?;
    for record in &records {
        let db = record["db_name"].as_str().ok_or_else(|| {
            DbError::Internal("corrupt table catalogue: table row is missing db_name".to_string())
        })?;
        let repo = record["repo_name"].as_str().ok_or_else(|| {
            DbError::Internal("corrupt table catalogue: table row is missing repo_name".to_string())
        })?;
        let Some(configs) = configs_by_repo.get_mut(&(db, repo)) else {
            continue;
        };
        let Some(name) = record["table_name"].as_str() else {
            return Err(DbError::Internal(format!(
                "corrupt table catalogue: repository ('{db}', '{repo}') has a table row without a table name"
            )));
        };
        configs.push(
            table_config_from_catalogue_record(name, record).map_err(|error| {
                DbError::Internal(format!(
                    "table '{name}' of repository ('{db}', '{repo}'): {error}"
                ))
            })?,
        );
    }
    let mut scopes = BTreeMap::new();
    for ((db, repo), configs) in configs_by_repo {
        let dropped = match captured.get(&(db, repo)) {
            Some(path) => store.dropped_tables_at(path).await?,
            None => Vec::new(),
        };
        let scope = ReplayScope::new(configs).with_dropped(dropped);
        scopes.insert((db.to_string(), repo.to_string()), scope);
    }
    Ok(scopes)
}
