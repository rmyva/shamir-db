//! What the DDL handlers would refuse only during the run, judged against the
//! catalogue and the function and validator names as the body leaves them. A
//! refusal of a running migration leaves the database fenced, so a plan and a
//! fresh apply refuse before any journal byte. A target the caller may not
//! touch is left to the authorization checks.

use shamir_collections::{TFxMap, TFxSet};
use shamir_query_types::admin::types::schema_migration::SchemaMigrationOp;
use shamir_query_types::read::IdPath;

use crate::access::{Action, ResourcePath};
use crate::engine::table::TableConfig;
use crate::query::batch::BatchError;
use crate::shamir_db::shamir_db::schema_management::{SCHEMA_FIELD, SCHEMA_VERSION_FIELD};
use crate::shamir_db::ShamirDb;
use crate::types::common::new_map;
use crate::types::value::QueryValue;
use crate::DbError;

use super::super::super::admin_dispatch::ShamirAdminExecutor;
use super::super::super::admin_table_index::check_create_index_shape;
use super::super::plan::{coded, map_store_error};
use super::apply_journal::plain;

/// One repository as the body leaves it, by the names tables bear at that point.
struct Repo<'a> {
    name: &'a str,
    live: TFxSet<String>,
    rows: TFxMap<String, QueryValue>,
    /// The name a present table bears today; absent for one the body creates.
    physical: TFxMap<String, String>,
    /// Indexes the body adds (`true`) or renames away (`false`).
    indexes: TFxMap<(String, String), bool>,
    /// Tables whose rules the body rewrote: their version is not known.
    rewritten: TFxSet<String>,
}

/// Judge `operations`, those of a migration nothing of which has run.
pub(in crate::shamir_db::execute) async fn preflight_catalogue(
    executor: &ShamirAdminExecutor,
    operations: &[SchemaMigrationOp],
) -> Result<(), BatchError> {
    refuse_registration_names(executor, operations).await?;
    let mut repos: TFxMap<&str, Repo<'_>> = TFxMap::default();
    for operation in operations {
        let Some(repo_name) = table_repo(operation) else {
            continue;
        };
        if !repos.contains_key(repo_name) {
            if let Some(repo) = load_repo(executor, repo_name).await? {
                repos.insert(repo_name, repo);
            }
        }
        // A missing repository has its own refusal.
        let Some(repo) = repos.get_mut(repo_name) else {
            continue;
        };
        match operation {
            SchemaMigrationOp::CreateTable(op) => {
                if let Some(retention) = &op.retention {
                    retention.validate().map_err(plain)?;
                }
                let name = op.create_table.as_str();
                // `if_not_exists` too: a migration's create must create.
                if repo.live.contains(name) {
                    let store = ResourcePath::store(executor.db_name.clone(), repo.name);
                    if may(executor, store, Action::Create).await {
                        return Err(coded(
                            "exists",
                            format!(
                                "Table '{name}' already exists in repository '{}'",
                                repo.name
                            ),
                        ));
                    }
                    continue;
                }
                let mut row = new_map();
                if op.schema.as_ref().is_some_and(|rules| !rules.is_empty()) {
                    row.insert(SCHEMA_FIELD.into(), QueryValue::List(Vec::new()));
                }
                check_store_name(name)?;
                repo.live.insert(name.to_owned());
                repo.rows.insert(name.to_owned(), QueryValue::Map(row));
                repo.physical.remove(name);
                repo.rewritten.insert(name.to_owned());
            }
            SchemaMigrationOp::RenameTable(op) => {
                let (from, to) = (op.rename_table.as_str(), op.to.as_str());
                if may_on_table(executor, repo, from, Action::Write).await
                    && rename_table(repo, from, to)?
                {
                    // `from` as the body names it here, as the handler will.
                    executor
                        .shamir
                        .ensure_table_unnamed(&executor.db_name, repo.name, from, "RENAME TABLE")
                        .await
                        .map_err(executor.holder_error_mapper().await)?;
                }
            }
            SchemaMigrationOp::CreateIndex(op) => {
                let (table, index) = (op.table.as_str(), op.create_index.as_str());
                if !may_on_table(executor, repo, table, Action::Write).await {
                    continue;
                }
                require_table(repo, table)?;
                if index_exists(executor, repo, table, index).await {
                    return Err(coded(
                        "exists",
                        format!("Index '{index}' already exists on table '{table}'"),
                    ));
                }
                check_create_index_shape(op)?;
                repo.indexes
                    .insert((table.to_owned(), index.to_owned()), true);
            }
            SchemaMigrationOp::RenameIndex(op) => {
                let (table, from, to) =
                    (op.table.as_str(), op.rename_index.as_str(), op.to.as_str());
                if !may_on_table(executor, repo, table, Action::Write).await {
                    continue;
                }
                // `if_exists` too: the end check wants the renamed index.
                if !index_exists(executor, repo, table, from).await {
                    require_table(repo, table)?;
                    return Err(rename_index_refusal(format!(
                        "index '{from}' not found on this table"
                    )));
                }
                if from == to {
                    continue;
                }
                shared_name(executor, repo, table, from).await?;
                if index_exists(executor, repo, table, to).await {
                    return Err(rename_index_refusal(format!(
                        "index '{to}' already exists on this table; cannot rename '{from}' to it"
                    )));
                }
                repo.indexes
                    .insert((table.to_owned(), from.to_owned()), false);
                repo.indexes.insert((table.to_owned(), to.to_owned()), true);
            }
            SchemaMigrationOp::SetTableSchema(op) => {
                let table = op.set_table_schema.as_str();
                if !may_on_table(executor, repo, table, Action::Manage).await {
                    continue;
                }
                require_record(executor, repo, table)?;
                if let Some(expected) = op.expected_version {
                    if !repo.rewritten.contains(table) {
                        let current = repo
                            .rows
                            .get(table)
                            .and_then(|row| row.get(SCHEMA_VERSION_FIELD))
                            .and_then(QueryValue::as_i64)
                            .unwrap_or(0) as u64;
                        if expected != current {
                            return Err(coded(
                                "version_conflict",
                                format!("expected schema_version {expected}, found {current}"),
                            ));
                        }
                    }
                }
                ShamirAdminExecutor::check_rule_shapes(&op.schema)?;
                executor
                    .check_rule_constraints(repo.name, &op.schema)
                    .await?;
                executor.parsed_rules(repo.name, &op.schema).await?;
                rewrite_rules(repo, table, None, true);
            }
            SchemaMigrationOp::AddSchemaRule(op) => {
                let table = op.add_schema_rule.as_str();
                if !may_on_table(executor, repo, table, Action::Manage).await {
                    continue;
                }
                require_record(executor, repo, table)?;
                let rule = std::slice::from_ref(&op.rule);
                ShamirAdminExecutor::check_rule_shapes(rule)?;
                executor.check_rule_constraints(repo.name, rule).await?;
                executor.parsed_rules(repo.name, rule).await?;
                rewrite_rules(repo, table, Some(&op.rule.path), true);
            }
            SchemaMigrationOp::RemoveSchemaRule(op) => {
                let table = op.remove_schema_rule.as_str();
                if !may_on_table(executor, repo, table, Action::Manage).await {
                    continue;
                }
                require_record(executor, repo, table)?;
                rewrite_rules(repo, table, Some(&op.path), false);
            }
            _ => {}
        }
    }
    Ok(())
}

/// A create over a taken function or validator name, a rename onto one, and an
/// alter, rename or unbind of one that is not there. A replacement needs an HMAC
/// tag and is refused before this.
async fn refuse_registration_names(
    executor: &ShamirAdminExecutor,
    operations: &[SchemaMigrationOp],
) -> Result<(), BatchError> {
    // Names the body takes (`true`) or frees.
    let mut functions: TFxMap<&str, bool> = TFxMap::default();
    let mut validators: TFxMap<&str, bool> = TFxMap::default();
    for operation in operations {
        match operation {
            SchemaMigrationOp::CreateFunction(op) => {
                take_function(executor, &mut functions, &op.create_function).await?;
            }
            SchemaMigrationOp::RenameFunction(op) => {
                let from = op.rename_function.as_str();
                if may(executor, ResourcePath::function(from), Action::Write).await {
                    require_function(executor, &functions, from).await?;
                }
                take_function(executor, &mut functions, &op.to).await?;
                functions.insert(from, false);
            }
            SchemaMigrationOp::AlterFunction(op) => {
                let name = op.alter_function.as_str();
                if may(executor, ResourcePath::function(name), Action::Write).await {
                    require_function(executor, &functions, name).await?;
                }
            }
            SchemaMigrationOp::CreateValidator(op) => {
                let name = op.create_validator.as_str();
                take_validator(executor, &mut validators, name, Action::Create).await?;
            }
            SchemaMigrationOp::RenameValidator(op) => {
                if may(executor, ResourcePath::FunctionNamespace, Action::Write).await {
                    require_validator(executor, &validators, &op.rename_validator)?;
                }
                take_validator(executor, &mut validators, &op.to, Action::Write).await?;
                validators.insert(&op.rename_validator, false);
            }
            SchemaMigrationOp::UnbindValidator(op) => {
                let path = ResourcePath::table(op.db.clone(), op.repo.clone(), op.table.clone());
                if may(executor, path, Action::Write).await {
                    require_validator(executor, &validators, &op.unbind_validator)?;
                }
            }
            _ => {}
        }
    }
    Ok(())
}

async fn require_function(
    executor: &ShamirAdminExecutor,
    names: &TFxMap<&str, bool>,
    name: &str,
) -> Result<(), BatchError> {
    let present = match names.get(name) {
        Some(present) => *present,
        None => executor
            .shamir
            .system_store()
            .load_function(name)
            .await
            .map_err(map_store_error)?
            .is_some(),
    };
    if present {
        return Ok(());
    }
    Err(refused(DbError::NotFound(format!(
        "function '{name}' not found"
    ))))
}

fn require_validator(
    executor: &ShamirAdminExecutor,
    names: &TFxMap<&str, bool>,
    name: &str,
) -> Result<(), BatchError> {
    let present = names
        .get(name)
        .copied()
        .unwrap_or_else(|| executor.shamir.validators().id_for_name(name).is_some());
    if present {
        return Ok(());
    }
    Err(refused(DbError::NotFound(format!(
        "validator '{name}' not found"
    ))))
}

async fn take_function<'a>(
    executor: &ShamirAdminExecutor,
    names: &mut TFxMap<&'a str, bool>,
    name: &'a str,
) -> Result<(), BatchError> {
    if !may(executor, ResourcePath::FunctionNamespace, Action::Create).await {
        return Ok(());
    }
    let taken = match names.get(name) {
        Some(taken) => *taken,
        None => {
            executor.shamir.functions().contains(name)
                || executor
                    .shamir
                    .system_store()
                    .load_function(name)
                    .await
                    .map_err(map_store_error)?
                    .is_some()
        }
    };
    if taken {
        return Err(coded("exists", format!("function '{name}' already exists")));
    }
    names.insert(name, true);
    Ok(())
}

async fn take_validator<'a>(
    executor: &ShamirAdminExecutor,
    names: &mut TFxMap<&'a str, bool>,
    name: &'a str,
    action: Action,
) -> Result<(), BatchError> {
    if !may(executor, ResourcePath::FunctionNamespace, action).await {
        return Ok(());
    }
    let taken = names
        .get(name)
        .copied()
        .unwrap_or_else(|| executor.shamir.validators().id_for_name(name).is_some());
    if taken {
        return Err(coded(
            "exists",
            format!("validator '{name}' already exists"),
        ));
    }
    names.insert(name, true);
    Ok(())
}

fn table_repo(operation: &SchemaMigrationOp) -> Option<&str> {
    match operation {
        SchemaMigrationOp::CreateTable(op) => Some(&op.repo),
        SchemaMigrationOp::RenameTable(op) => Some(&op.repo),
        SchemaMigrationOp::CreateIndex(op) => Some(&op.repo),
        SchemaMigrationOp::RenameIndex(op) => Some(&op.repo),
        SchemaMigrationOp::SetTableSchema(op) => Some(&op.repo),
        SchemaMigrationOp::AddSchemaRule(op) => Some(&op.repo),
        SchemaMigrationOp::RemoveSchemaRule(op) => Some(&op.repo),
        _ => None,
    }
}

async fn load_repo<'a>(
    executor: &ShamirAdminExecutor,
    name: &'a str,
) -> Result<Option<Repo<'a>>, BatchError> {
    let shamir = &executor.shamir;
    let db_name = executor.db_name.as_str();
    let Some(db) = shamir.get_db(db_name) else {
        return Ok(None);
    };
    if db.get_repo(name).is_none() {
        return Ok(None);
    }
    let rows = shamir
        .table_catalogue_snapshot(db_name, name)
        .await
        .map_err(map_store_error)?;
    let live: TFxSet<String> = db
        .list_tables(name)
        .map_err(|error| plain(error.to_string()))?
        .into_iter()
        .collect();
    let physical = live
        .iter()
        .map(|table| (table.clone(), table.clone()))
        .collect();
    Ok(Some(Repo {
        name,
        live,
        rows,
        physical,
        indexes: TFxMap::default(),
        rewritten: TFxSet::default(),
    }))
}

/// Whether the handler would let this caller reach its own refusal.
async fn may(executor: &ShamirAdminExecutor, path: ResourcePath, action: Action) -> bool {
    executor
        .shamir
        .authorize_access(&executor.actor, &path, action)
        .await
        .is_ok()
}

async fn may_on_table(
    executor: &ShamirAdminExecutor,
    repo: &Repo<'_>,
    table: &str,
    action: Action,
) -> bool {
    let current = repo.physical.get(table).map_or(table, String::as_str);
    let path = ResourcePath::table(executor.db_name.clone(), repo.name, current);
    may(executor, path, action).await
}

/// The refusal of a DDL handler whose error is the storage error itself.
fn refused(error: DbError) -> BatchError {
    BatchError::QueryError {
        alias: String::new(),
        message: error.to_string(),
        code: error.code().map(str::to_owned),
    }
}

fn require_table(repo: &Repo<'_>, table: &str) -> Result<(), BatchError> {
    if repo.live.contains(table) {
        return Ok(());
    }
    Err(refused(DbError::NotFound(format!(
        "Table '{table}' not found"
    ))))
}

fn require_record(
    executor: &ShamirAdminExecutor,
    repo: &Repo<'_>,
    table: &str,
) -> Result<(), BatchError> {
    if repo.live.contains(table) {
        return Ok(());
    }
    Err(coded(
        "not_found",
        format!("table '{}/{}/{table}'", executor.db_name, repo.name),
    ))
}

/// The name a table's stores are made from, as CREATE and RENAME judge it.
fn check_store_name(name: &str) -> Result<(), BatchError> {
    TableConfig::new(name)
        .with_new_store_id()
        .validate_store_name()
        .map_err(refused)
}

/// An index name an earlier release let two families share: RENAME INDEX
/// cannot tell which one is meant.
async fn shared_name(
    executor: &ShamirAdminExecutor,
    repo: &Repo<'_>,
    table: &str,
    index: &str,
) -> Result<(), BatchError> {
    // A name the body itself gave is of one family.
    if repo
        .indexes
        .contains_key(&(table.to_owned(), index.to_owned()))
    {
        return Ok(());
    }
    let Some(current) = repo.physical.get(table) else {
        return Ok(());
    };
    let Some(db) = executor.shamir.get_db(&executor.db_name) else {
        return Ok(());
    };
    let Ok(manager) = db.get_table(repo.name, current).await else {
        return Ok(());
    };
    let families = [
        manager.index_exists(index).await,
        manager.unique_index_exists(index).await,
        manager.sorted_index_exists(index).await,
        manager.index2_exists(index).await,
    ]
    .into_iter()
    .filter(|present| *present)
    .count();
    if families > 1 {
        return Err(coded(
            "cross_family_collision",
            format!(
                "index '{index}' exists in {families} different index families on table \
                 '{table}'; RENAME INDEX cannot tell which one is meant"
            ),
        ));
    }
    Ok(())
}

/// The guards of `rename_table_as` over the catalogue, then the rename itself.
/// `Ok(false)`: the handler completes an interrupted rename, unguarded.
fn rename_table(repo: &mut Repo<'_>, from: &str, to: &str) -> Result<bool, BatchError> {
    if from == to {
        return Err(refused(DbError::Validation(
            "rename recovery identity mismatch".into(),
        )));
    }
    // An interrupted rename left this destination: the handler completes it.
    let recovering = repo
        .rows
        .get(to)
        .and_then(|row| row.get("rename_from"))
        .and_then(QueryValue::as_str)
        == Some(from);
    if !recovering {
        if repo.live.contains(to) || repo.rows.contains_key(to) {
            return Err(refused(DbError::Validation(format!(
                "cannot rename table '{from}' to '{to}': '{to}' already exists"
            ))));
        }
        if !repo.live.contains(from) {
            return Err(refused(DbError::NotFound(format!(
                "Table '{from}' not found"
            ))));
        }
        let schema = repo.rows.get(from).and_then(|row| row.get(SCHEMA_FIELD));
        if schema.is_some_and(|schema| !matches!(schema, QueryValue::Null)) {
            return Err(refused(DbError::Validation(format!(
                "cannot rename schema-bearing table '{from}'"
            ))));
        }
        ShamirDb::check_fk_snapshot(&repo.rows, from).map_err(refused)?;
        check_store_name(to)?;
    }
    repo.live.remove(from);
    repo.live.insert(to.to_owned());
    if let Some(row) = repo.rows.remove(from) {
        repo.rows.insert(to.to_owned(), row);
    }
    if let Some(current) = repo.physical.remove(from) {
        repo.physical.insert(to.to_owned(), current);
    }
    let moved: Vec<(String, bool)> = repo
        .indexes
        .iter()
        .filter(|((table, _), _)| table == from)
        .map(|((_, index), present)| (index.clone(), *present))
        .collect();
    for (index, present) in moved {
        repo.indexes.remove(&(from.to_owned(), index.clone()));
        repo.indexes.insert((to.to_owned(), index), present);
    }
    if repo.rewritten.remove(from) {
        repo.rewritten.insert(to.to_owned());
    }
    Ok(!recovering)
}

async fn index_exists(
    executor: &ShamirAdminExecutor,
    repo: &Repo<'_>,
    table: &str,
    index: &str,
) -> bool {
    if let Some(present) = repo.indexes.get(&(table.to_owned(), index.to_owned())) {
        return *present;
    }
    let Some(current) = repo.physical.get(table) else {
        return false;
    };
    let Some(db) = executor.shamir.get_db(&executor.db_name) else {
        return false;
    };
    match db.get_table(repo.name, current).await {
        Ok(manager) => manager.any_index_exists(index).await,
        Err(_) => false,
    }
}

fn rename_index_refusal(reason: String) -> BatchError {
    coded("rename_index_failed", DbError::Internal(reason).to_string())
}

/// Rewrite the rules of `table`: all of them without `path`, otherwise the rule
/// at `path`. No rule a migration may write carries a foreign key.
fn rewrite_rules(repo: &mut Repo<'_>, table: &str, path: Option<&IdPath>, writes: bool) {
    repo.rewritten.insert(table.to_owned());
    let Some(QueryValue::Map(row)) = repo.rows.get_mut(table) else {
        return;
    };
    let mut rules = match row.get(SCHEMA_FIELD) {
        Some(QueryValue::List(rules)) => rules.clone(),
        // Removing from a table without rules writes nothing.
        _ if !writes => return,
        _ => Vec::new(),
    };
    match path {
        Some(path) => rules.retain(|rule| !rule_is_at(rule, path)),
        None => rules.clear(),
    }
    row.insert(SCHEMA_FIELD.into(), QueryValue::List(rules));
}

fn rule_is_at(rule: &QueryValue, path: &IdPath) -> bool {
    rule.get("path")
        .and_then(QueryValue::as_array)
        .is_some_and(|ids| {
            ids.iter()
                .map(QueryValue::as_i64)
                .eq(path.segments().iter().map(|id| Some(id.get() as i64)))
        })
}
