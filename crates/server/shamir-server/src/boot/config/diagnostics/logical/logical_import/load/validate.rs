//! Post-load validation: re-read the staged content through the engine read
//! facade (same MaintenanceGate freeze and system-repo capture as the export
//! driver) and compare it against the artifact inventory: counts per table,
//! key sets, value equality, access settings, ownership and modes. The
//! artifact side is the record inventory preflight distilled, so the input
//! file is not read here again.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use shamir_db::access::{principal64, Actor, ResourceMeta};
use shamir_db::engine::db_instance::logical_export::{LogicalExport, MaintenanceGate};
use shamir_db::{DbError, ShamirDb};
use shamir_query_types::admin::Retention;
use shamir_server_security::user_directory::{FjallUserDirectory, StoredUserIdentity};
use shamir_sync::replication_seed::{from_query_value, TableBufferSettings};
use shamir_types::types::value::QueryValue;
use tokio_util::sync::CancellationToken;

use super::super::super::buffer_settings;
use super::super::error::LogicalImportError;
use super::preflight::{record_digest, Preflight, RecordSummary};
use crate::boot::config::diagnostics::logical::logical_dump::{
    logical_table_refusal, repository_has_default_durability, unsupported_definition_owner,
    REFUSED_DEFINITION_FAMILIES,
};

/// Validate the staged database against the artifact. `home` stays open;
/// the freeze admission is attempt-owned like the export driver's. Both
/// callers pass a freshly opened engine (the driver re-opens the staged
/// directory after flushing and dropping the loading engine; the idempotent
/// retry opens the published target), so a pass can never rest on memory.
pub(crate) async fn run(
    home: &ShamirDb,
    pf: &Preflight,
    db_name: &str,
    owner_ids: &BTreeMap<String, u64>,
    cancel: &CancellationToken,
) -> Result<(), LogicalImportError> {
    if cancel.is_cancelled() {
        return Err(LogicalImportError::Cancelled);
    }
    let owned = home.clone();
    let expected = Expected::new(pf, db_name, owner_ids);
    // Shared read-path admission: the engine read facade refuses unopened
    // tables (a booted server opens every catalogue table). Both the stage
    // validation and the idempotent-retry check re-read through this
    // function, so opening every catalogue table here keeps the two read
    // paths from ever diverging again.
    open_catalogue_tables(&owned, pf, db_name).await?;
    let cancel = cancel.clone();
    // The gate carries engine errors only: keep a cancellation beside it.
    let cancelled = Arc::new(AtomicBool::new(false));
    let saw_cancel = Arc::clone(&cancelled);
    let gate = MaintenanceGate::default();
    let checked = gate
        .with_freeze(move |guard| {
            Box::pin(async move {
                let work = async {
                    let db = owned
                        .get_db(&expected.db_name)
                        .ok_or_else(|| mismatch("database did not load".into()))?;
                    owned.check_seed_catalogue().await?;
                    let reader = owned
                        .system_store()
                        .capture_logical_export(&db, guard)
                        .await?;
                    check_definitions(&reader, &expected).await?;
                    check_records(&reader, &expected, &cancel).await?;
                    Ok(())
                }
                .await;
                work.map_err(|e: LogicalImportError| match e {
                    LogicalImportError::Validation(message) => {
                        DbError::Validation(format!("logical-import validation: {message}"))
                    }
                    LogicalImportError::Cancelled => {
                        saw_cancel.store(true, Ordering::Release);
                        DbError::Validation("logical-import cancelled".into())
                    }
                    other => DbError::Validation(format!("{other:#}")),
                })
            })
        })
        .await;
    if cancelled.load(Ordering::Acquire) {
        return Err(LogicalImportError::Cancelled);
    }
    checked?;
    Ok(())
}

/// The accounts called `names` as the user directory of `data_dir` stores
/// them, disabled ones included; a login still does not find those.
fn stored_identities<'a>(
    data_dir: &Path,
    names: impl Iterator<Item = &'a String>,
) -> Result<Vec<StoredUserIdentity>, String> {
    let directory = FjallUserDirectory::open(data_dir.join("users"))
        .map_err(|e| format!("cannot open the user directory: {e}"))?;
    names
        .map(|name| {
            directory
                .stored_identity_by_name(name)
                .map_err(|e| format!("cannot read identity '{name}': {e}"))?
                .ok_or_else(|| format!("user directory lost identity '{name}'"))
        })
        .collect()
}

/// Owner ids of a published target. The state of an account is not judged: it
/// may have changed since the import.
pub(crate) fn target_owner_ids<'a>(
    target: &Path,
    names: impl Iterator<Item = &'a String>,
) -> Result<BTreeMap<String, u64>, LogicalImportError> {
    let stored = stored_identities(target, names).map_err(LogicalImportError::Receipt)?;
    Ok(stored
        .into_iter()
        .map(|identity| (identity.username, principal64(identity.user_id)))
        .collect())
}

/// After the first load every owner is on disk under its minted id, disabled
/// and without a password.
pub(crate) fn validate_stage_identities(
    stage: &Path,
    expected: &BTreeMap<String, u64>,
) -> Result<(), LogicalImportError> {
    for identity in stored_identities(stage, expected.keys()).map_err(mismatch)? {
        let name = &identity.username;
        if expected.get(name) != Some(&principal64(identity.user_id)) {
            return Err(mismatch(format!("identity '{name}' has another user id")));
        }
        if !identity.disabled {
            return Err(mismatch(format!("identity '{name}' is not disabled")));
        }
        if identity.password_chosen {
            return Err(mismatch(format!("identity '{name}' has a password")));
        }
    }
    Ok(())
}

#[derive(Clone)]
struct Expected {
    db_name: String,
    database: ResourceMeta,
    repos: BTreeMap<String, ResourceMeta>,
    tables: BTreeMap<String, TableExpectation>,
    /// Server-wide access entries by their settings-table key.
    access: BTreeMap<String, ResourceMeta>,
    /// Per-table record summaries the preflight stream distilled from the
    /// artifact. The artifact is proven unchanged between preflight and
    /// here (full import: `input_reverify`; retry: the receipt digest),
    /// so the Records section is compared from this inventory instead of
    /// a fourth full read of the artifact.
    records: BTreeMap<String, RecordSummary>,
}

#[derive(Clone)]
struct TableExpectation {
    enable_indexes: bool,
    /// `(buffer_ttl_ms, buffer_settings)` as the artifact has them.
    buffer: (Option<u64>, Option<TableBufferSettings>),
    retention: Option<Retention>,
    meta: ResourceMeta,
}

impl Expected {
    fn new(pf: &Preflight, db_name: &str, owner_ids: &BTreeMap<String, u64>) -> Self {
        let meta = |owner: &Option<String>, mode: u16| ResourceMeta {
            owner: owner
                .as_deref()
                .and_then(|name| owner_ids.get(name).copied())
                .map_or(Actor::System, Actor::from_owner_id),
            group: None,
            mode,
        };
        let repos = pf
            .repos
            .iter()
            .map(|(name, item)| (name.clone(), meta(&item.owner, item.mode)))
            .collect();
        let tables = pf
            .tables
            .values()
            .map(|item| {
                (
                    format!("{}/{}", item.repository, item.name),
                    TableExpectation {
                        enable_indexes: item.enable_indexes,
                        buffer: (item.buffer_ttl_ms, item.buffer_settings),
                        retention: item.retention.clone(),
                        meta: meta(&item.owner, item.mode),
                    },
                )
            })
            .collect();
        let access = pf
            .access
            .iter()
            .map(|setting| {
                (
                    setting.stored_key().to_owned(),
                    meta(&setting.owner, setting.mode),
                )
            })
            .collect();
        Self {
            db_name: db_name.to_owned(),
            database: meta(&pf.database.owner, pf.database.mode),
            repos,
            tables,
            access,
            records: pf.records.clone(),
        }
    }
}

fn mismatch(message: String) -> LogicalImportError {
    LogicalImportError::Validation(message)
}

/// Open every catalogue table of the imported database on the given engine.
/// The single shared opener for both callers of [`run`]: the post-load
/// validation of a freshly staged database and the integrity re-check of an
/// already-published target.
async fn open_catalogue_tables(
    home: &ShamirDb,
    pf: &Preflight,
    db_name: &str,
) -> Result<(), LogicalImportError> {
    let db = home
        .get_db(db_name)
        .ok_or_else(|| mismatch("database did not load".into()))?;
    for item in pf.tables.values() {
        db.get_table(&item.repository, &item.name)
            .await
            .map_err(|e| {
                mismatch(format!(
                    "cannot open table '{}/{}': {e}",
                    item.repository, item.name
                ))
            })?;
    }
    Ok(())
}

fn text<'a>(row: &'a QueryValue, key: &str) -> Result<&'a str, LogicalImportError> {
    row.get(key)
        .and_then(QueryValue::as_str)
        .ok_or_else(|| mismatch(format!("catalogue row is missing '{key}'")))
}

async fn check_definitions(
    reader: &LogicalExport<'_>,
    expected: &Expected,
) -> Result<(), LogicalImportError> {
    let mut database_identities = BTreeMap::new();
    let mut database_rows = reader.catalogue_rows("databases").await?;
    while let Some(page) = database_rows.next_page().await? {
        for (_, row) in page {
            let name = text(&row, "name")?.to_owned();
            if let Some(identity) = row.get("identity").and_then(QueryValue::as_str) {
                database_identities.insert(identity.to_owned(), name);
            }
        }
    }
    let mut seen_repos = BTreeSet::new();
    let mut seen_tables = BTreeSet::new();
    let mut access = BTreeMap::new();
    for family in ["databases", "repositories", "tables", "settings"] {
        let mut rows = reader.catalogue_rows(family).await?;
        while let Some(page) = rows.next_page().await? {
            for (_, row) in page {
                match family {
                    "databases" => {
                        if text(&row, "name")? != expected.db_name {
                            continue;
                        }
                        if ResourceMeta::from_record(&row) != expected.database {
                            return Err(mismatch(
                                "database ownership or mode does not match the artifact".into(),
                            ));
                        }
                    }
                    "repositories" => {
                        if text(&row, "db_name")? != expected.db_name {
                            continue;
                        }
                        let name = text(&row, "repo_name")?.to_owned();
                        let item = expected.repos.get(&name).ok_or_else(|| {
                            mismatch(format!("staged repository '{name}' is not in the artifact"))
                        })?;
                        if !repository_has_default_durability(row.get("durability")) {
                            return Err(mismatch(format!(
                                "repository '{name}' durability does not match the artifact"
                            )));
                        }
                        if ResourceMeta::from_record(&row) != *item {
                            return Err(mismatch(format!(
                                "repository '{name}' ownership or mode does not match the artifact"
                            )));
                        }
                        seen_repos.insert(name);
                    }
                    "tables" => {
                        if text(&row, "db_name")? != expected.db_name {
                            continue;
                        }
                        let repo = text(&row, "repo_name")?.to_owned();
                        let name = text(&row, "table_name")?.to_owned();
                        let key = format!("{repo}/{name}");
                        let item = expected.tables.get(&key).ok_or_else(|| {
                            mismatch(format!("staged table '{key}' is not in the artifact"))
                        })?;
                        if !matches!(row.get("schema_version"), None | Some(QueryValue::Int(0)))
                            || !matches!(row.get("schema"), None | Some(QueryValue::Null))
                        {
                            return Err(mismatch(format!(
                                "table '{key}' schema state does not match the artifact"
                            )));
                        }
                        match row.get("enable_indexes") {
                            Some(QueryValue::Bool(actual)) if *actual == item.enable_indexes => {}
                            _ => {
                                return Err(mismatch(format!(
                                    "table '{key}' enable_indexes does not match the artifact"
                                )))
                            }
                        }
                        if ResourceMeta::from_record(&row) != item.meta {
                            return Err(mismatch(format!(
                                "table '{key}' ownership or mode does not match the artifact"
                            )));
                        }
                        let view = reader.table(&repo, &name)?;
                        if let Some(reason) = logical_table_refusal(&view).await? {
                            return Err(mismatch(format!("table '{key}' {reason}")));
                        }
                        let buffer = view.buffer_config().await?;
                        if buffer_settings::to_dump(buffer.as_ref()) != item.buffer {
                            return Err(mismatch(format!(
                                "table '{key}' buffer configuration does not match the artifact"
                            )));
                        }
                        if view.retention().await? != item.retention {
                            return Err(mismatch(format!(
                                "table '{key}' history retention does not match the artifact"
                            )));
                        }
                        seen_tables.insert(key);
                    }
                    _ => {
                        let value = row
                            .get("value")
                            .ok_or_else(|| mismatch("setting row has no value".into()))?;
                        access.insert(
                            text(&row, "key")?.to_owned(),
                            ResourceMeta::from_record(value),
                        );
                    }
                }
            }
        }
    }
    if access != expected.access {
        return Err(mismatch(
            "server-wide access settings do not match the artifact".into(),
        ));
    }
    for family in REFUSED_DEFINITION_FAMILIES {
        let mut rows = reader.catalogue_rows(family).await?;
        while let Some(page) = rows.next_page().await? {
            for (_, row) in page {
                // A row whose owner cannot be told is refused as well.
                let refuses = unsupported_definition_owner(
                    family,
                    &row,
                    &expected.db_name,
                    &database_identities,
                )
                .unwrap_or(true);
                if refuses {
                    return Err(mismatch(format!(
                        "unsupported catalogue family '{family}' affects the imported database"
                    )));
                }
            }
        }
    }
    if seen_repos.len() != expected.repos.len()
        || seen_tables.len() != expected.tables.len()
        || !expected.repos.keys().all(|repo| seen_repos.contains(repo))
        || !expected
            .tables
            .keys()
            .all(|table| seen_tables.contains(table))
    {
        return Err(mismatch(
            "staged repository/table inventory differs from the artifact".into(),
        ));
    }
    Ok(())
}

/// Streaming comparison of staged records against the artifact inventory
/// that preflight distilled: each side is reduced to a per-table count and
/// a commutative digest (sum of per-record hashes over raw key + canonical
/// value), so no whole table is held in memory and record order does not
/// matter. Only the staged side is read here; the artifact side is the
/// preflight summary, valid because the input is proven unchanged.
async fn check_records(
    reader: &LogicalExport<'_>,
    expected: &Expected,
    cancel: &CancellationToken,
) -> Result<(), LogicalImportError> {
    let mut staged: BTreeMap<String, RecordSummary> = BTreeMap::new();
    for key in expected.tables.keys() {
        if cancel.is_cancelled() {
            return Err(LogicalImportError::Cancelled);
        }
        let (repo, table) = key.split_once('/').expect("table key shape");
        let mut rows = reader.records(repo, table).await?;
        while let Some(page) = rows.next_page().await? {
            for (raw_key, value) in page {
                let logical = from_query_value(&value)
                    .map_err(|e| mismatch(format!("staged value cannot be re-encoded: {e}")))?;
                let summary = staged.entry(key.clone()).or_default();
                summary.count += 1;
                summary.digest = summary
                    .digest
                    .wrapping_add(record_digest(raw_key.as_ref(), &logical)?);
            }
        }
    }
    for (table, summary) in &expected.records {
        let observed = staged.get(table).cloned().unwrap_or_default();
        if observed.count != summary.count || observed.digest != summary.digest {
            return Err(mismatch(format!(
                "records of '{table}' differ from the artifact"
            )));
        }
    }
    if staged.len() != expected.records.len() {
        return Err(mismatch(
            "staged record inventory differs from the artifact".into(),
        ));
    }
    Ok(())
}
