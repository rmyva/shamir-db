//! The member names of the positional admin replies: a map-valued result
//! travels as its values alone, in declaration order, and every client names
//! them by this table. `test-vectors/admin_reply_members.json` mirrors it for
//! the TypeScript client.

use crate::admin::ListOp;
use crate::batch::BatchOp;

/// Reply key of an operation -> its member lists, told apart by length.
pub const ADMIN_REPLY_MEMBERS: &[(&str, &[&[&str]])] = &[
    ("create_db", &[&["created", "existed", "db"]]),
    ("drop_db", &[&["dropped", "existed"]]),
    ("rename_db", &[&["renamed_db", "to"]]),
    ("create_repo", &[&["created_repo", "created", "existed"]]),
    ("drop_repo", &[&["dropped_repo", "existed"]]),
    ("rename_repo", &[&["renamed_repo", "to"]]),
    (
        "create_table",
        &[&["created_table", "repo", "created", "existed"]],
    ),
    ("drop_table", &[&["dropped_table", "existed"]]),
    ("rename_table", &[&["renamed_table", "to", "repo"]]),
    (
        "create_index",
        &[
            &["created_index", "table", "index_type"],
            &["created_index", "table", "unique", "sorted"],
            &["created_index", "table", "repo", "created", "existed"],
        ],
    ),
    ("drop_index", &[&["dropped_index", "existed"]]),
    (
        "rename_index",
        &[
            &["renamed_index", "existed"],
            &["renamed_index", "to", "table", "repo", "existed"],
        ],
    ),
    ("create_user", &[&["created_user"]]),
    ("drop_user", &[&["dropped_user", "existed"]]),
    ("grant_role", &[&["granted_role", "user"]]),
    ("revoke_role", &[&["revoked_role", "user"]]),
    ("create_group", &[&["created_group", "group_id"]]),
    ("drop_group", &[&["dropped_group_id", "existed"]]),
    ("rename_group", &[&["renamed_group", "to"]]),
    ("add_group_member", &[&["added_to_group", "user"]]),
    ("remove_group_member", &[&["removed_from_group", "user"]]),
    ("create_validator", &[&["created_validator", "id"]]),
    ("drop_validator", &[&["dropped_validator", "existed"]]),
    ("rename_validator", &[&["renamed_validator", "to"]]),
    ("bind_validator", &[&["bound_validator", "table"]]),
    (
        "unbind_validator",
        &[&["unbound_validator", "table", "existed"]],
    ),
    ("create_function", &[&["created_function"]]),
    ("drop_function", &[&["dropped_function", "existed"]]),
    ("rename_function", &[&["renamed_function", "to"]]),
    (
        "create_function_folder",
        &[&["created_function_folder", "created"]],
    ),
    (
        "rename_function_folder",
        &[&["renamed_function_folder", "to"]],
    ),
    ("alter_function", &[&["altered_function", "optimize"]]),
    ("export_function", &[&["wasm", "source", "hash"]]),
    (
        "check_function",
        &[&[
            "ok",
            "size",
            "abi",
            "origin",
            "hash",
            "functions",
            "imports",
            "exports",
        ]],
    ),
    (
        "start_migration",
        &[&[
            "migration_id",
            "phase",
            "table",
            "src_repo",
            "dst_repo",
            "dst_engine",
        ]],
    ),
    (
        "commit_migration",
        &[&[
            "migration_id",
            "phase",
            "tail_drained",
            "src_records",
            "dst_records",
            "records_copied",
        ]],
    ),
    ("rollback_migration", &[&["migration_id", "phase"]]),
    (
        "migration_status",
        &[&[
            "migration_id",
            "phase",
            "table",
            "src_repo",
            "dst_repo",
            "dst_engine",
            "snapshot_lsn",
            "last_lsn_applied",
            "records_copied",
            "shadow_lag",
        ]],
    ),
    (
        "create_replication_profile",
        &[&["created_replication_profile"]],
    ),
    (
        "drop_replication_profile",
        &[&["dropped_replication_profile", "existed"]],
    ),
    ("create_publication", &[&["created_publication"]]),
    ("drop_publication", &[&["dropped_publication", "existed"]]),
    ("create_subscription", &[&["created_subscription"]]),
    ("drop_subscription", &[&["dropped_subscription", "existed"]]),
    ("alter_subscription", &[&["altered_subscription"]]),
    ("set_retention", &[&["set_retention", "repo", "ok"]]),
    ("purge_history", &[&["purge_history", "repo", "purged"]]),
    ("list_journal_holds", &[&["repo", "journal_holds"]]),
    (
        "cancel_journal_hold",
        &[&["cancel_journal_hold", "repo", "ok"]],
    ),
    ("list_databases", &[&["databases"]]),
    ("list_repos", &[&["repos"]]),
    ("list_tables", &[&["tables", "repo"]]),
];

/// Members of one row of `list_journal_holds`, itself positional.
pub const JOURNAL_HOLD_MEMBERS: &[&str] = &[
    "id",
    "account",
    "follower_id",
    "node_id",
    "floor",
    "expires_in_secs",
];

/// The names of the `arity` values `key` answers with.
pub fn admin_reply_members(key: &str, arity: usize) -> Option<&'static [&'static str]> {
    let (_, lists) = ADMIN_REPLY_MEMBERS.iter().find(|(name, _)| *name == key)?;
    lists.iter().copied().find(|members| members.len() == arity)
}

/// Whether `members` is a declared reply, for the server to hold its own
/// replies to the table.
pub fn is_admin_reply(members: &[&str]) -> bool {
    ADMIN_REPLY_MEMBERS
        .iter()
        .any(|(_, lists)| lists.contains(&members))
}

/// The reply key of `op`; `None` when its reply is not positional.
pub fn admin_reply_key(op: &BatchOp) -> Option<&'static str> {
    Some(match op {
        BatchOp::List(ListOp::Databases) => "list_databases",
        BatchOp::List(ListOp::Repos) => "list_repos",
        BatchOp::List(ListOp::Tables { .. }) => "list_tables",
        BatchOp::CreateDb(_) => "create_db",
        BatchOp::DropDb(_) => "drop_db",
        BatchOp::RenameDb(_) => "rename_db",
        BatchOp::CreateRepo(_) => "create_repo",
        BatchOp::DropRepo(_) => "drop_repo",
        BatchOp::RenameRepo(_) => "rename_repo",
        BatchOp::CreateTable(_) => "create_table",
        BatchOp::DropTable(_) => "drop_table",
        BatchOp::RenameTable(_) => "rename_table",
        BatchOp::CreateIndex(_) => "create_index",
        BatchOp::DropIndex(_) => "drop_index",
        BatchOp::RenameIndex(_) => "rename_index",
        BatchOp::CreateUser(_) => "create_user",
        BatchOp::DropUser(_) => "drop_user",
        BatchOp::GrantRole(_) => "grant_role",
        BatchOp::RevokeRole(_) => "revoke_role",
        BatchOp::CreateGroup(_) => "create_group",
        BatchOp::DropGroup(_) => "drop_group",
        BatchOp::RenameGroup(_) => "rename_group",
        BatchOp::AddGroupMember(_) => "add_group_member",
        BatchOp::RemoveGroupMember(_) => "remove_group_member",
        BatchOp::CreateValidator(_) => "create_validator",
        BatchOp::DropValidator(_) => "drop_validator",
        BatchOp::RenameValidator(_) => "rename_validator",
        BatchOp::BindValidator(_) => "bind_validator",
        BatchOp::UnbindValidator(_) => "unbind_validator",
        BatchOp::CreateFunction(_) => "create_function",
        BatchOp::DropFunction(_) => "drop_function",
        BatchOp::RenameFunction(_) => "rename_function",
        BatchOp::CreateFunctionFolder(_) => "create_function_folder",
        BatchOp::RenameFunctionFolder(_) => "rename_function_folder",
        BatchOp::AlterFunction(_) => "alter_function",
        BatchOp::ExportFunction(_) => "export_function",
        BatchOp::CheckFunction(_) => "check_function",
        BatchOp::StartMigration(_) => "start_migration",
        BatchOp::CommitMigration(_) => "commit_migration",
        BatchOp::RollbackMigration(_) => "rollback_migration",
        BatchOp::MigrationStatus(_) => "migration_status",
        BatchOp::CreateReplicationProfile(_) => "create_replication_profile",
        BatchOp::DropReplicationProfile(_) => "drop_replication_profile",
        BatchOp::CreatePublication(_) => "create_publication",
        BatchOp::DropPublication(_) => "drop_publication",
        BatchOp::CreateSubscription(_) => "create_subscription",
        BatchOp::DropSubscription(_) => "drop_subscription",
        BatchOp::AlterSubscription(_) => "alter_subscription",
        BatchOp::SetRetention(_) => "set_retention",
        BatchOp::PurgeHistory(_) => "purge_history",
        BatchOp::ListJournalHolds(_) => "list_journal_holds",
        BatchOp::CancelJournalHold(_) => "cancel_journal_hold",
        _ => return None,
    })
}
