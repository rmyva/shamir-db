//! The shell command grammar (design `docs/dev-artifacts/design/admin-shell.md`
//! §§4.1, §4.3), split by topic: the clap option structs, the command enum and
//! the stable command-id projection. The grammar of the administrative and
//! document commands lives beside their workers in `commands/`. No I/O and no
//! session state live here.

mod activity;
mod command;
mod command_id;
mod maintenance;
mod options;
mod security;

pub(super) use activity::ActivityCli;
pub(super) use command::Command;
pub(super) use command_id::command_id;
pub(super) use maintenance::{
    BackupCli, DiagCli, ExportCli, ImportCli, OnlineExportCli, ProfileCommand, ScheduleCli,
    SchemaMigrationCli, VersionCommand,
};
pub(super) use options::{AuthKind, CommandArgs, Mode, Outcome, ShellArgs};
pub(super) use security::{KeyCli, PasswordCli, RestCli, RightsCommand};
