//! Exact table/index/schema-rule postconditions shared by apply and reconcile.

use shamir_query_types::admin::types::schema_migration::SchemaMigrationOp;
use shamir_query_types::read::IdPath;
use shamir_query_types::write::DVal;
use shamir_types::core::own_frame::on_heap;

use crate::query::admin::{FieldRuleDto, SetTableSchemaOp};
use crate::query::batch::BatchError;
use crate::shamir_db::shamir_db::schema_management::SCHEMA_FIELD;
use crate::shamir_db::ShamirDb;

use super::super::super::super::admin_dispatch::ShamirAdminExecutor;
use super::super::super::super::schema_codec::checked_catalogue_rules;
use super::super::super::plan::{coded, map_store_error};
use super::super::apply_journal::plain;
use super::later::{
    index_after, index_taken_again, rules_rewritten, rules_written_one_by_one, table_after,
    table_taken_again,
};

pub(in super::super) fn table_exists(shamir: &ShamirDb, db: &str, repo: &str, table: &str) -> bool {
    shamir
        .get_db(db)
        .is_some_and(|instance| instance.has_table(repo, table))
}

pub(in super::super) async fn index_exists(
    executor: &ShamirAdminExecutor,
    repo: &str,
    table: &str,
    index: &str,
) -> Result<bool, BatchError> {
    if !table_exists(&executor.shamir, &executor.db_name, repo, table) {
        return Ok(false);
    }
    let Some(instance) = executor.shamir.get_db(&executor.db_name) else {
        return Ok(false);
    };
    let table_manager = instance
        .get_table(repo, table)
        .await
        .map_err(map_store_error)?;
    Ok(table_manager.any_index_exists(index).await)
}

/// The stored declarative schema rule set of a table, de-interned to DTOs.
pub(in super::super) async fn stored_rules(
    executor: &ShamirAdminExecutor,
    repo: &str,
    table: &str,
) -> Result<Vec<FieldRuleDto>, BatchError> {
    let record = executor
        .shamir
        .system_store()
        .load_table_record(&executor.db_name, repo, table)
        .await
        .map_err(map_store_error)?
        .ok_or_else(|| {
            coded(
                "schema_migration_postcondition_failed",
                format!(
                    "table '{}/{repo}/{table}' has no catalogue record",
                    executor.db_name
                ),
            )
        })?;
    let interner_manager = executor
        .shamir
        .resolve_repo_interner(&executor.db_name, repo)
        .await
        .map_err(map_store_error)?;
    let interner = interner_manager
        .get()
        .await
        .map_err(|error| plain(error.to_string()))?;
    checked_catalogue_rules(record.get(SCHEMA_FIELD), interner)
}

/// Whether `stored` is the rule `intended`. `keyset_safe` is the server's own
/// stamp, not part of the intent.
pub(in super::super) fn same_rule(stored: &FieldRuleDto, intended: &FieldRuleDto) -> bool {
    stored.path == intended.path
        && stored.r#type == intended.r#type
        && stored.constraints == intended.constraints
}

/// Whether the stored rule set is the intended one, in order.
pub(in super::super) fn same_rules(stored: &[FieldRuleDto], intended: &[FieldRuleDto]) -> bool {
    stored.len() == intended.len() && stored.iter().zip(intended).all(|(s, i)| same_rule(s, i))
}

/// Whether a `one_of` member holds a map.
fn holds_map(member: &DVal) -> bool {
    match member {
        DVal::Map(_) => true,
        DVal::Array(items) => items.iter().any(holds_map),
        _ => false,
    }
}

/// `member` as servers that lost map members stored it.
fn maps_as_null(member: &DVal) -> DVal {
    match member {
        DVal::Map(_) => DVal::Null,
        DVal::Array(items) => DVal::Array(items.iter().map(maps_as_null).collect()),
        other => other.clone(),
    }
}

/// An interrupted run of an earlier server stored a map member of `one_of` as
/// null, which no postcondition accepts. When the stored rules differ from
/// `intended` in that only, store the intended ones.
pub(in super::super) async fn restore_map_members(
    executor: &ShamirAdminExecutor,
    repo: &str,
    table: &str,
    intended: &[FieldRuleDto],
) -> Result<(), BatchError> {
    let members = |rule: &FieldRuleDto| rule.constraints.one_of.iter().flatten().any(holds_map);
    if !intended.iter().any(members) {
        return Ok(());
    }
    let mut lossy = intended.to_vec();
    for member in lossy
        .iter_mut()
        .flat_map(|rule| rule.constraints.one_of.iter_mut().flatten())
    {
        *member = maps_as_null(member);
    }
    if !same_rules(&stored_rules(executor, repo, table).await?, &lossy) {
        return Ok(());
    }
    log::warn!(
        "schema migration resume: '{}/{repo}/{table}' holds null for a one_of map member; \
         storing the rules of the migration",
        executor.db_name
    );
    let op = SetTableSchemaOp {
        set_table_schema: table.to_owned(),
        repo: repo.to_owned(),
        schema: intended.to_vec(),
        expected_version: None,
    };
    on_heap(|| executor.handle_set_table_schema(&op)).await?;
    Ok(())
}

/// [`same_rules`] of the rules at none of the `rewritten` paths.
fn same_rules_outside(
    stored: &[FieldRuleDto],
    intended: &[FieldRuleDto],
    rewritten: &[&IdPath],
) -> bool {
    let outside = |rule: &&FieldRuleDto| !rewritten.contains(&&rule.path);
    let mut stored = stored.iter().filter(outside);
    let mut intended = intended.iter().filter(outside);
    loop {
        match (stored.next(), intended.next()) {
            (None, None) => return true,
            (Some(stored), Some(intended)) if same_rule(stored, intended) => {}
            _ => return false,
        }
    }
}

/// Exact §4.2 postcondition of one operation. `created_from_absent` carries
/// the create-time pre-image (a create whose object already existed is a
/// conflict, never `if_not_exists` success). `later` are the body's
/// operations that ran after it: the effect is looked for where they left it.
/// Returns the completion evidence string on success.
pub(in super::super) async fn verify_postcondition(
    executor: &ShamirAdminExecutor,
    db: &str,
    operation: &SchemaMigrationOp,
    created_from_absent: bool,
    later: &[SchemaMigrationOp],
) -> Result<String, BatchError> {
    let failed = |detail: String| coded("schema_migration_postcondition_failed", detail);
    match operation {
        SchemaMigrationOp::CreateTable(op) => {
            if !created_from_absent {
                return Err(failed(format!(
                    "create table '{}/{}': object already existed before the operation \
                     (conflicting definition, never an if_not_exists success)",
                    op.repo, op.create_table
                )));
            }
            let table = table_after(later, &op.repo, &op.create_table);
            if !table_exists(&executor.shamir, db, &op.repo, table) {
                return Err(failed(format!(
                    "create table '{}/{}': object is absent after execution",
                    op.repo, op.create_table
                )));
            }
            let rules = op.schema.as_deref().unwrap_or_default();
            let rewritten = rules_written_one_by_one(later, &op.repo, &op.create_table);
            if let (false, Some(rewritten)) = (rules.is_empty(), rewritten) {
                let stored = stored_rules(executor, &op.repo, table).await?;
                if !same_rules_outside(&stored, rules, &rewritten) {
                    return Err(failed(format!(
                        "create table '{}/{}': stored rule set differs from the intended one",
                        op.repo, op.create_table
                    )));
                }
            }
            Ok(format!("created table '{}/{}'", op.repo, op.create_table))
        }
        SchemaMigrationOp::DropTable(op) => {
            if table_exists(&executor.shamir, db, &op.repo, &op.drop_table) {
                return Err(failed(format!(
                    "drop table '{}/{}': object is still present after execution",
                    op.repo, op.drop_table
                )));
            }
            Ok(format!("dropped table '{}/{}'", op.repo, op.drop_table))
        }
        SchemaMigrationOp::RenameTable(op) => {
            let source = !table_taken_again(later, &op.repo, &op.rename_table)
                && table_exists(&executor.shamir, db, &op.repo, &op.rename_table);
            let to = table_after(later, &op.repo, &op.to);
            if source || !table_exists(&executor.shamir, db, &op.repo, to) {
                return Err(failed(format!(
                    "rename table '{}/{}' → '{}': source present or destination absent",
                    op.repo, op.rename_table, op.to
                )));
            }
            Ok(format!(
                "renamed table '{}/{}' → '{}'",
                op.repo, op.rename_table, op.to
            ))
        }
        SchemaMigrationOp::CreateIndex(op) => {
            if !created_from_absent {
                return Err(failed(format!(
                    "create index '{}' on '{}/{}': index already existed before the \
                     operation (conflicting definition)",
                    op.create_index, op.repo, op.table
                )));
            }
            let (table, index) = index_after(later, &op.repo, &op.table, &op.create_index);
            if !on_heap(|| index_exists(executor, &op.repo, table, index)).await? {
                return Err(failed(format!(
                    "create index '{}' on '{}/{}': index is absent after execution",
                    op.create_index, op.repo, op.table
                )));
            }
            Ok(format!(
                "created index '{}' on '{}/{}'",
                op.create_index, op.repo, op.table
            ))
        }
        SchemaMigrationOp::DropIndex(op) => {
            if on_heap(|| index_exists(executor, &op.repo, &op.table, &op.drop_index)).await? {
                return Err(failed(format!(
                    "drop index '{}' on '{}/{}': index is still present after execution",
                    op.drop_index, op.repo, op.table
                )));
            }
            Ok(format!(
                "dropped index '{}' on '{}/{}'",
                op.drop_index, op.repo, op.table
            ))
        }
        SchemaMigrationOp::RenameIndex(op) => {
            // A rename onto the same name is a no-op.
            let parent = table_after(later, &op.repo, &op.table);
            let source = op.rename_index != op.to
                && !index_taken_again(later, &op.repo, &op.table, &op.rename_index)
                && on_heap(|| index_exists(executor, &op.repo, parent, &op.rename_index)).await?;
            let (table, to) = index_after(later, &op.repo, &op.table, &op.to);
            if source || !on_heap(|| index_exists(executor, &op.repo, table, to)).await? {
                return Err(failed(format!(
                    "rename index '{}' → '{}' on '{}/{}': source present or destination absent",
                    op.rename_index, op.to, op.repo, op.table
                )));
            }
            Ok(format!(
                "renamed index '{}' → '{}' on '{}/{}'",
                op.rename_index, op.to, op.repo, op.table
            ))
        }
        SchemaMigrationOp::SetTableSchema(op) => {
            let table = table_after(later, &op.repo, &op.set_table_schema);
            let rules = stored_rules(executor, &op.repo, table).await?;
            let rewritten = rules_written_one_by_one(later, &op.repo, &op.set_table_schema);
            if rewritten.is_some_and(|paths| !same_rules_outside(&rules, &op.schema, &paths)) {
                return Err(failed(format!(
                    "set table schema '{}/{}': stored rule set differs from the intended one",
                    op.repo, op.set_table_schema
                )));
            }
            Ok(format!(
                "set schema of table '{}/{}' ({} rules)",
                op.repo,
                op.set_table_schema,
                op.schema.len()
            ))
        }
        SchemaMigrationOp::AddSchemaRule(op) => {
            let table = table_after(later, &op.repo, &op.add_schema_rule);
            let rules = stored_rules(executor, &op.repo, table).await?;
            let path = Some(&op.rule.path);
            if !rules_rewritten(later, &op.repo, &op.add_schema_rule, path)
                && !rules.iter().any(|rule| same_rule(rule, &op.rule))
            {
                return Err(failed(format!(
                    "add schema rule '{}/{}': intended rule is not stored verbatim",
                    op.repo, op.add_schema_rule
                )));
            }
            Ok(format!(
                "added schema rule to table '{}/{}'",
                op.repo, op.add_schema_rule
            ))
        }
        SchemaMigrationOp::RemoveSchemaRule(op) => {
            let table = table_after(later, &op.repo, &op.remove_schema_rule);
            let rules = stored_rules(executor, &op.repo, table).await?;
            let path = Some(&op.path);
            if !rules_rewritten(later, &op.repo, &op.remove_schema_rule, path)
                && rules.iter().any(|rule| rule.path == op.path)
            {
                return Err(failed(format!(
                    "remove schema rule '{}/{}': a rule with the removed path is still stored",
                    op.repo, op.remove_schema_rule
                )));
            }
            Ok(format!(
                "removed schema rule from table '{}/{}'",
                op.repo, op.remove_schema_rule
            ))
        }
        _ => Err(plain("not a table/index/schema-rule operation".to_string())),
    }
}
