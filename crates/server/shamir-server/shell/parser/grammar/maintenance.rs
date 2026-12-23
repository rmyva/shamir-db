//! Maintenance, diagnostics, profile and version grammar.

#[derive(clap::Subcommand)]
pub(in crate::shell::parser) enum BackupCli {
    /// Start an online copy into a server-side absolute destination root;
    /// the path is passed unmodified and only the server validates it.
    Start {
        #[arg(long, value_name = "DIR")]
        to: String,
        #[arg(long)]
        yes: bool,
    },
    /// Show the typed status of the current (or last) copy.
    Status,
    /// Cancel the current run on this node (no id).
    Cancel {
        #[arg(long)]
        yes: bool,
    },
    /// Explained only: verify one snapshot offline.
    Verify { snapshot: String },
    /// Explained only: restore one snapshot.
    Restore,
    /// Explained only: take a stopped-server snapshot.
    Snapshot,
    /// Backup schedule state.
    Schedule {
        #[command(subcommand)]
        action: ScheduleCli,
    },
}

#[derive(clap::Subcommand)]
pub(in crate::shell::parser) enum ScheduleCli {
    /// Show the configured schedule.
    Show,
}

#[derive(clap::Subcommand)]
pub(in crate::shell::parser) enum SchemaMigrationCli {
    /// Migration status of the database identity ID; with a migration
    /// document, its coverage against the journal.
    Status {
        #[arg(long, value_name = "ID")]
        database_id: String,
        #[arg(long, value_name = "PATH")]
        file: Option<String>,
    },
    /// The server's plan for the next migration of the document.
    Plan {
        #[arg(long, value_name = "ID")]
        database_id: String,
        #[arg(long, value_name = "PATH")]
        file: Option<String>,
    },
    /// Apply the next migration of the document.
    Apply {
        #[arg(long, value_name = "ID")]
        database_id: String,
        #[arg(long, value_name = "PATH")]
        file: Option<String>,
        #[arg(long)]
        yes: bool,
    },
}

#[derive(clap::Subcommand)]
pub(in crate::shell::parser) enum ExportCli {
    /// Explained only: the server's offline logical-export command.
    Logical,
    /// Online logical export job (SCRAM only).
    Online {
        #[command(subcommand)]
        action: OnlineExportCli,
    },
}

#[derive(clap::Subcommand)]
pub(in crate::shell::parser) enum OnlineExportCli {
    Start {
        database: String,
        #[arg(long)]
        repo: Option<String>,
        #[arg(long)]
        table: Option<String>,
        #[arg(long)]
        schema_only: bool,
        #[arg(long)]
        include_artifacts: bool,
        #[arg(long)]
        yes: bool,
    },
    Status,
    Cancel {
        #[arg(long)]
        yes: bool,
    },
}

#[derive(clap::Subcommand)]
pub(in crate::shell::parser) enum ImportCli {
    /// Explained only: the server's offline logical-import command.
    Logical,
}

#[derive(clap::Subcommand)]
pub(in crate::shell::parser) enum DiagCli {
    /// Explained only: the offline integrity check.
    Integrity,
    /// WAL watermark / pending / commit telemetry.
    Wal,
    /// Effective-versus-stored durability of one repository.
    Durability { repo: String },
}

#[derive(clap::Subcommand)]
pub(in crate::shell::parser) enum ProfileCommand {
    /// List the profile names in the profile directory.
    List,
    /// Show one profile; the pin is reported as present/absent only.
    Show { name: String },
}

#[derive(clap::Subcommand)]
pub(in crate::shell::parser) enum VersionCommand {
    /// Show the observed format epoch and stamp outcome (no stamp re-read;
    /// stored durable-policy overrides are read at request time).
    Show,
    /// Show the boot-captured format-stamp state (the P1 status view).
    Stamp,
    /// Explained only: the manual offline format migration.
    Migrate,
}
