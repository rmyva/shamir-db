//! What the operations after one did to the objects it worked on, so that its
//! check looks where they left its effect. `later` are the operations of the
//! body that ran after it.

use shamir_query_types::admin::types::schema_migration::SchemaMigrationOp;
use shamir_query_types::read::IdPath;

/// What the table `repo/name` is called after `later`.
pub(in crate::shamir_db::execute::admin_db_schema_migration) fn table_after<'a>(
    later: &'a [SchemaMigrationOp],
    repo: &str,
    name: &'a str,
) -> &'a str {
    later.iter().fold(name, |name, operation| match operation {
        SchemaMigrationOp::RenameTable(op) if op.repo == repo && op.rename_table == name => &op.to,
        _ => name,
    })
}

/// Whether `later` renamed the table: a renamed table has a new store.
pub(in crate::shamir_db::execute::admin_db_schema_migration) fn table_moved(
    later: &[SchemaMigrationOp],
    repo: &str,
    name: &str,
) -> bool {
    later.iter().any(|operation| {
        matches!(operation, SchemaMigrationOp::RenameTable(op)
            if op.repo == repo && op.rename_table == name)
    })
}

/// The table and the name of the index `repo/table/index` after `later`.
pub(in crate::shamir_db::execute::admin_db_schema_migration) fn index_after<'a>(
    later: &'a [SchemaMigrationOp],
    repo: &str,
    table: &'a str,
    index: &'a str,
) -> (&'a str, &'a str) {
    later.iter().fold(
        (table, index),
        |(table, index), operation| match operation {
            SchemaMigrationOp::RenameTable(op) if op.repo == repo && op.rename_table == table => {
                (&op.to, index)
            }
            SchemaMigrationOp::RenameIndex(op)
                if op.repo == repo && op.table == table && op.rename_index == index =>
            {
                (table, &op.to)
            }
            _ => (table, index),
        },
    )
}

pub(in crate::shamir_db::execute::admin_db_schema_migration) fn function_after<'a>(
    later: &'a [SchemaMigrationOp],
    name: &'a str,
) -> &'a str {
    later.iter().fold(name, |name, operation| match operation {
        SchemaMigrationOp::RenameFunction(op) if op.rename_function == name => &op.to,
        _ => name,
    })
}

pub(in crate::shamir_db::execute::admin_db_schema_migration) fn validator_after<'a>(
    later: &'a [SchemaMigrationOp],
    name: &'a str,
) -> &'a str {
    later.iter().fold(name, |name, operation| match operation {
        SchemaMigrationOp::RenameValidator(op) if op.rename_validator == name => &op.to,
        _ => name,
    })
}

/// Whether `later` gives the freed table name `repo/name` to a table again.
pub(in crate::shamir_db::execute::admin_db_schema_migration) fn table_taken_again(
    later: &[SchemaMigrationOp],
    repo: &str,
    name: &str,
) -> bool {
    later.iter().any(|operation| match operation {
        SchemaMigrationOp::CreateTable(op) => op.repo == repo && op.create_table == name,
        SchemaMigrationOp::RenameTable(op) => op.repo == repo && op.to == name,
        _ => false,
    })
}

/// Whether `later` gives the freed index name to an index of the same table.
pub(in crate::shamir_db::execute::admin_db_schema_migration) fn index_taken_again<'a>(
    later: &'a [SchemaMigrationOp],
    repo: &str,
    mut table: &'a str,
    index: &str,
) -> bool {
    later.iter().any(|operation| match operation {
        SchemaMigrationOp::RenameTable(op) => {
            if op.repo == repo && op.rename_table == table {
                table = &op.to;
            }
            false
        }
        SchemaMigrationOp::CreateIndex(op) => {
            op.repo == repo && op.table == table && op.create_index == index
        }
        SchemaMigrationOp::RenameIndex(op) => {
            op.repo == repo && op.table == table && op.to == index
        }
        _ => false,
    })
}

pub(in crate::shamir_db::execute::admin_db_schema_migration) fn function_taken_again(
    later: &[SchemaMigrationOp],
    name: &str,
) -> bool {
    later.iter().any(|operation| match operation {
        SchemaMigrationOp::CreateFunction(op) => op.create_function == name,
        SchemaMigrationOp::RenameFunction(op) => op.to == name,
        _ => false,
    })
}

pub(in crate::shamir_db::execute::admin_db_schema_migration) fn validator_taken_again(
    later: &[SchemaMigrationOp],
    name: &str,
) -> bool {
    later.iter().any(|operation| match operation {
        SchemaMigrationOp::CreateValidator(op) => op.create_validator == name,
        SchemaMigrationOp::RenameValidator(op) => op.to == name,
        _ => false,
    })
}

/// The paths of `repo/table` whose rules `later` adds or removes, or `None`
/// when it sets the whole rule set.
pub(in crate::shamir_db::execute::admin_db_schema_migration) fn rules_written_one_by_one<'a>(
    later: &'a [SchemaMigrationOp],
    repo: &str,
    mut table: &'a str,
) -> Option<Vec<&'a IdPath>> {
    let mut paths = Vec::new();
    for operation in later {
        let (target, path) = match operation {
            SchemaMigrationOp::RenameTable(op) => {
                if op.repo == repo && op.rename_table == table {
                    table = &op.to;
                }
                continue;
            }
            SchemaMigrationOp::SetTableSchema(op) => ((&op.repo, &op.set_table_schema), None),
            SchemaMigrationOp::AddSchemaRule(op) => {
                ((&op.repo, &op.add_schema_rule), Some(&op.rule.path))
            }
            SchemaMigrationOp::RemoveSchemaRule(op) => {
                ((&op.repo, &op.remove_schema_rule), Some(&op.path))
            }
            _ => continue,
        };
        if target.0 == repo && target.1 == table {
            paths.push(path?);
        }
    }
    Some(paths)
}

/// Whether `later` rewrites the rules of `repo/table`: any of them without a
/// `path`, else the one at `path`.
pub(in crate::shamir_db::execute::admin_db_schema_migration) fn rules_rewritten<'a>(
    later: &'a [SchemaMigrationOp],
    repo: &str,
    mut table: &'a str,
    path: Option<&IdPath>,
) -> bool {
    later.iter().any(|operation| {
        let (target, touches) = match operation {
            SchemaMigrationOp::RenameTable(op) => {
                if op.repo == repo && op.rename_table == table {
                    table = &op.to;
                }
                return false;
            }
            SchemaMigrationOp::SetTableSchema(op) => ((&op.repo, &op.set_table_schema), true),
            SchemaMigrationOp::AddSchemaRule(op) => (
                (&op.repo, &op.add_schema_rule),
                path.is_none() || path == Some(&op.rule.path),
            ),
            SchemaMigrationOp::RemoveSchemaRule(op) => (
                (&op.repo, &op.remove_schema_rule),
                path.is_none() || path == Some(&op.path),
            ),
            _ => return false,
        };
        touches && target.0 == repo && target.1 == table
    })
}

/// The optimize mode `later` leaves on the function `name`, if it alters it.
pub(in crate::shamir_db::execute::admin_db_schema_migration) fn optimize_after<'a>(
    later: &'a [SchemaMigrationOp],
    mut name: &'a str,
) -> Option<&'a str> {
    let mut mode = None;
    for operation in later {
        match operation {
            SchemaMigrationOp::RenameFunction(op) if op.rename_function == name => name = &op.to,
            SchemaMigrationOp::AlterFunction(op) if op.alter_function == name => {
                mode = Some(op.optimize.as_str());
            }
            _ => {}
        }
    }
    mode
}

/// `operation` of the function family with the names `later` left: of what it
/// created, renamed to, altered or unbound. A rename source stays, it is gone.
pub(in crate::shamir_db::execute::admin_db_schema_migration) fn followed(
    operation: &SchemaMigrationOp,
    later: &[SchemaMigrationOp],
) -> SchemaMigrationOp {
    let mut followed = operation.clone();
    match &mut followed {
        SchemaMigrationOp::CreateFunction(op) => {
            op.create_function = function_after(later, &op.create_function).to_owned();
        }
        SchemaMigrationOp::RenameFunction(op) => {
            op.to = function_after(later, &op.to).to_owned();
        }
        SchemaMigrationOp::AlterFunction(op) => {
            op.alter_function = function_after(later, &op.alter_function).to_owned();
        }
        SchemaMigrationOp::CreateValidator(op) => {
            op.create_validator = validator_after(later, &op.create_validator).to_owned();
        }
        SchemaMigrationOp::RenameValidator(op) => {
            op.to = validator_after(later, &op.to).to_owned();
        }
        SchemaMigrationOp::BindValidator(op) => {
            op.table = table_after(later, &op.repo, &op.table).to_owned();
            op.bind_validator = validator_after(later, &op.bind_validator).to_owned();
        }
        SchemaMigrationOp::UnbindValidator(op) => {
            op.table = table_after(later, &op.repo, &op.table).to_owned();
            op.unbind_validator = validator_after(later, &op.unbind_validator).to_owned();
        }
        _ => {}
    }
    followed
}
