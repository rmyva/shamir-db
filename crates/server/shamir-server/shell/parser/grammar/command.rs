//! The command enum: one variant per command family.

use super::activity::ActivityCli;
use super::maintenance::{
    BackupCli, DiagCli, ExportCli, ImportCli, ProfileCommand, SchemaMigrationCli, VersionCommand,
};
use super::options::AuthKind;
use super::security::{KeyCli, PasswordCli, RestCli, RightsCommand};
use crate::shell::commands::data::{DataCli, TxCli};
use crate::shell::commands::manage::{
    DbCli, DdlCli, FunctionCli, GroupCli, HoldsCli, IndexCli, ReplicationCli, RepoCli, RoleCli,
    SchemaCli, ShapesCli, TableCli, UserCli, ValidatorCli,
};
use crate::shell::commands::{AuditCli, LogCli, MetricsCli};

/// The command grammar; no free-form tail, so extra argv tokens are usage refusals.
#[derive(clap::Subcommand)]
pub(in crate::shell::parser) enum Command {
    /// Establish or switch an authenticated session.
    Connect {
        name: Option<String>,
        #[arg(long, value_enum)]
        auth: Option<AuthKind>,
    },
    /// Round-trip the live connection.
    Ping,
    /// Local profile-directory commands (no secret is ever displayed).
    Profile {
        #[command(subcommand)]
        action: ProfileCommand,
    },
    Db {
        #[command(subcommand)]
        action: DbCli,
    },
    Repo {
        #[command(subcommand)]
        action: RepoCli,
    },
    Table {
        #[command(subcommand)]
        action: TableCli,
    },
    Index {
        #[command(subcommand)]
        action: IndexCli,
    },
    /// Declarative schema rules of a table.
    Schema {
        #[command(subcommand)]
        action: SchemaCli,
    },
    Function {
        #[command(subcommand)]
        action: FunctionCli,
    },
    Validator {
        #[command(subcommand)]
        action: ValidatorCli,
    },
    /// Server state: the P1 operator state snapshot (design §4.2).
    Status,
    /// `version show`: observed format epoch and stamp outcome (§4.2);
    /// the shell never reads the data directory.
    Version {
        #[command(subcommand)]
        action: VersionCommand,
    },
    /// Replication profiles, publications, subscriptions and status.
    Replication {
        #[command(subcommand)]
        action: ReplicationCli,
    },
    /// Data views, queries and writes; the database is always explicit.
    Data {
        #[command(subcommand)]
        action: DataCli,
    },
    /// Interactive transactions.
    Tx {
        #[command(subcommand)]
        action: TxCli,
    },
    /// The change journal of a repository after a version.
    Changes {
        repo: String,
        from: u64,
        #[arg(long, value_name = "N")]
        limit: Option<u64>,
        /// Name the incarnation of each change's table.
        #[arg(long)]
        incarnations: bool,
    },
    /// Wait until a committed version is visible.
    Wait {
        repo: String,
        version: u64,
        #[arg(long, value_name = "MS")]
        timeout_ms: Option<u64>,
    },
    /// Principal directory (rights §4.3).
    User {
        #[command(subcommand)]
        action: UserCli,
    },
    /// Groups and their members (rights §4.3).
    Group {
        #[command(subcommand)]
        action: GroupCli,
    },
    /// Roles of an account.
    Role {
        #[command(subcommand)]
        action: RoleCli,
    },
    /// Access rights of one tree node (rights §4.3).
    Rights {
        #[command(subcommand)]
        action: RightsCommand,
    },
    /// The HTTPS REST session of this login.
    Rest {
        #[command(subcommand)]
        action: RestCli,
    },
    /// Authentication-key administration (list, enroll, revoke).
    Key {
        #[command(subcommand)]
        action: KeyCli,
    },
    /// The password of the logged-in account.
    Password {
        #[command(subcommand)]
        action: PasswordCli,
    },
    /// End this session on the server; `--others` ends every other session
    /// of the account too.
    Logout {
        #[arg(long)]
        others: bool,
        #[arg(long)]
        yes: bool,
    },
    /// End the sessions of USER (superuser); `--session` ends only the one
    /// `activity sessions` shows with that handle.
    Kick {
        user: String,
        #[arg(long, value_name = "HANDLE")]
        session: Option<String>,
        #[arg(long)]
        yes: bool,
    },
    /// Operator activity view and cooperative cancellation (activity §4.5).
    Activity {
        #[command(subcommand)]
        action: ActivityCli,
    },
    /// Lines of the server log (superuser).
    Log(LogCli),
    /// Records of the audit log (superuser).
    Audit(AuditCli),
    /// The current metrics of the server (superuser).
    Metrics(MetricsCli),
    /// Query-shape statistics.
    Shapes {
        #[command(subcommand)]
        action: ShapesCli,
    },
    /// Journal holds of replicas' first loads.
    Holds {
        #[command(subcommand)]
        action: HoldsCli,
    },
    /// DDL operation status.
    Ddl {
        #[command(subcommand)]
        action: DdlCli,
    },
    /// Online copy of the running server (design §4.7); SCRAM only.
    Backup {
        #[command(subcommand)]
        action: BackupCli,
    },
    /// Application-schema migrations of one database (design §4.8).
    SchemaMigration {
        #[command(subcommand)]
        action: SchemaMigrationCli,
    },
    /// Logical export manual (design §4.9); explained only, never executed.
    Export {
        #[command(subcommand)]
        action: ExportCli,
    },
    /// Logical import manual (design §4.9); explained only, never executed.
    Import {
        #[command(subcommand)]
        action: ImportCli,
    },
    /// Diagnostics (design §4.10).
    Diag {
        #[command(subcommand)]
        action: DiagCli,
    },
    /// `chmod PATH MODE`: change the mode bits of one resource (rights
    /// §4.3); SCRAM only and confirmation required.
    Chmod {
        path: String,
        mode: String,
        #[arg(long)]
        yes: bool,
    },
    /// `chown PATH OWNER`: change the owner of one resource (rights §4.3);
    /// SCRAM only and confirmation required.
    Chown {
        path: String,
        owner: String,
        #[arg(long)]
        yes: bool,
    },
    /// `chgrp PATH GROUP`: change the group of one resource (rights §4.3);
    /// SCRAM only and confirmation required.
    Chgrp {
        path: String,
        group: String,
        #[arg(long)]
        yes: bool,
    },
}
