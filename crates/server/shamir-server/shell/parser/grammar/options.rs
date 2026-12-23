//! Shell options, run mode, authentication kind and the command wrapper.

use clap::Parser as ClapParser;
use serde_json::Value as Json;

use super::command::Command;
use crate::shell::output::ShellError;

/// Batch or interactive; interactive defaults the no-echo prompt source.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(in crate::shell::parser) enum Mode {
    Batch,
    Interactive,
}

/// One dispatched outcome: command id, wire op, result.
pub(in crate::shell::parser) type Outcome =
    (&'static str, Option<&'static str>, Result<Json, ShellError>);

#[derive(Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub(in crate::shell::parser) enum AuthKind {
    Scram,
    Key,
    Browser,
    Resume,
}

impl AuthKind {
    pub(in crate::shell::parser) fn check(self) -> Result<(), ShellError> {
        match self {
            Self::Scram | Self::Key => Ok(()),
            Self::Browser => Err(ShellError::Deferred),
            Self::Resume => Err(ShellError::Resume),
        }
    }
}

/// Shell-level options, parsed only from the argv before the literal `--`.
#[derive(ClapParser)]
#[command(
    name = "shamir-server shell",
    disable_help_flag = true,
    disable_version_flag = true
)]
pub(in crate::shell::parser) struct ShellArgs {
    /// Connection profile name from the profile directory.
    #[arg(long, value_name = "NAME")]
    pub(in crate::shell::parser) profile: Option<String>,

    /// Authentication kind (SCRAM by default).
    #[arg(long, value_enum, default_value = "scram", value_name = "AUTH")]
    pub(in crate::shell::parser) auth: AuthKind,

    /// Session resume is refused outright.
    #[arg(long)]
    pub(in crate::shell::parser) resume: bool,

    /// Read the secret from standard input.
    #[arg(long)]
    pub(in crate::shell::parser) secret_stdin: bool,

    /// Read the secret from file descriptor N (Unix only).
    #[arg(long, value_name = "N")]
    pub(in crate::shell::parser) secret_fd: Option<u32>,

    /// Read the secret from the fixed, auth-matched environment variable.
    #[arg(long, value_name = "NAME")]
    pub(in crate::shell::parser) secret_env: Option<String>,

    /// Read the secret with a no-echo terminal prompt (explicit; batch mode
    /// must always name the source).
    #[arg(long)]
    pub(in crate::shell::parser) secret_prompt: bool,

    /// Read the private key from PATH for key login (never from an argument).
    #[arg(long, value_name = "PATH")]
    pub(in crate::shell::parser) key_file: Option<String>,

    /// Quiet: suppress interactive diagnostics on stderr.
    #[arg(short = 'q', conflicts_with = "verbose")]
    pub(in crate::shell::parser) quiet: bool,

    /// Verbose: extra informational lines on stderr only.
    #[arg(short = 'v')]
    pub(in crate::shell::parser) verbose: bool,

    /// Disable color (PR1 emits no color).
    #[arg(long)]
    pub(in crate::shell::parser) no_color: bool,

    /// Local assertion of the output schema version; only 1 is accepted.
    #[arg(long, value_name = "VERSION")]
    pub(in crate::shell::parser) output_version: Option<u32>,
}

/// The single-command grammar wrapper (the command enum is a `Subcommand`).
#[derive(ClapParser)]
#[command(
    name = "shamir-server shell",
    disable_help_flag = true,
    disable_version_flag = true
)]
pub(in crate::shell::parser) struct CommandArgs {
    #[command(subcommand)]
    pub(in crate::shell::parser) command: Command,
}
