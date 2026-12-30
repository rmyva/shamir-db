//! The stable command id of every command.

use super::activity::ActivityCli;
use super::command::Command;
use super::maintenance::{
    BackupCli, DiagCli, ExportCli, ImportCli, OnlineExportCli, ProfileCommand, ScheduleCli,
    SchemaMigrationCli, VersionCommand,
};
use super::security::{KeyCli, PasswordCli, RestCli, RightsCommand};
use crate::shell::commands::{AuditCli, LogCli, MetricsCli};

/// Stable space-separated command id for the JSON v1 `command` field.
pub(in crate::shell::parser) fn command_id(command: &Command) -> &'static str {
    match command {
        Command::Connect { .. } => "connect",
        Command::Ping => "ping",
        Command::Profile { action } => match action {
            ProfileCommand::List => "profile list",
            ProfileCommand::Show { .. } => "profile show",
        },
        Command::Db { action } => action.id(),
        Command::Repo { action } => action.id(),
        Command::Table { action } => action.id(),
        Command::Index { action } => action.id(),
        Command::Schema { action } => action.id(),
        Command::Function { action } => action.id(),
        Command::Validator { action } => action.id(),
        Command::Status => "status",
        Command::Version { action } => match action {
            VersionCommand::Show => "version show",
            VersionCommand::Stamp => "version stamp",
            VersionCommand::Migrate => "version migrate",
        },
        Command::Replication { action } => action.id(),
        Command::Data { action } => action.id(),
        Command::Tx { action } => action.id(),
        Command::Changes { .. } => "changes",
        Command::Wait { .. } => "wait",
        Command::User { action } => action.id(),
        Command::Group { action } => action.id(),
        Command::Role { action } => action.id(),
        Command::Rights {
            action: RightsCommand::Show { .. },
        } => "rights show",
        Command::Password {
            action: PasswordCli::Change { .. },
        } => "password change",
        Command::Rest { action } => match action {
            RestCli::Ping { .. } => "rest ping",
            RestCli::Count { .. } => "rest count",
        },
        Command::Key { action } => match action {
            KeyCli::List { .. } => "key list",
            KeyCli::Enroll { .. } => "key enroll",
            KeyCli::Revoke { .. } => "key revoke",
        },
        Command::Logout { .. } => "logout",
        Command::Kick { .. } => "kick",
        Command::Activity { action } => match action {
            ActivityCli::Sessions { .. } => "activity sessions",
            ActivityCli::Requests { .. } => "activity requests",
            ActivityCli::Cancel { .. } => "activity cancel",
            ActivityCli::Transactions { .. } => "activity transactions",
            ActivityCli::Cursors { .. } => "activity cursors",
            ActivityCli::CancelTx { .. } => "activity cancel-tx",
            ActivityCli::CancelCursor { .. } => "activity cancel-cursor",
        },
        Command::Log(_) => LogCli::ID,
        Command::Audit(_) => AuditCli::ID,
        Command::Metrics(_) => MetricsCli::ID,
        Command::Shapes { action } => action.id(),
        Command::Holds { action } => action.id(),
        Command::Ddl { action } => action.id(),
        Command::Backup { action } => match action {
            BackupCli::Start { .. } => "backup start",
            BackupCli::Status => "backup status",
            BackupCli::Cancel { .. } => "backup cancel",
            BackupCli::Verify { .. } => "backup verify",
            BackupCli::Restore => "backup restore",
            BackupCli::Snapshot => "backup snapshot",
            BackupCli::Schedule {
                action: ScheduleCli::Show,
            } => "backup schedule show",
        },
        Command::SchemaMigration { action } => match action {
            SchemaMigrationCli::Status { .. } => "schema-migration status",
            SchemaMigrationCli::Plan { .. } => "schema-migration plan",
            SchemaMigrationCli::Apply { .. } => "schema-migration apply",
        },
        Command::Export {
            action: ExportCli::Logical,
        } => "export logical",
        Command::Export {
            action: ExportCli::Online { action },
        } => match action {
            OnlineExportCli::Start { .. } => "export online start",
            OnlineExportCli::Status => "export online status",
            OnlineExportCli::Cancel { .. } => "export online cancel",
        },
        Command::Import {
            action: ImportCli::Logical,
        } => "import logical",
        Command::Diag { action } => match action {
            DiagCli::Integrity => "diag integrity",
            DiagCli::Wal => "diag wal",
            DiagCli::Durability { .. } => "diag durability",
        },
        Command::Chmod { .. } => "chmod",
        Command::Chown { .. } => "chown",
        Command::Chgrp { .. } => "chgrp",
    }
}
