//! `activity` grammar.

/// `activity` grammar: the shell-side command type is
/// [`crate::shell::commands::ActivityCommand`]; this is its argv shape.
#[derive(clap::Subcommand)]
pub(in crate::shell::parser) enum ActivityCli {
    /// List the live sessions.
    Sessions {
        #[arg(long)]
        all: bool,
        #[arg(long)]
        limit: Option<u32>,
    },
    /// List the in-flight request executions.
    Requests {
        #[arg(long)]
        all: bool,
        #[arg(long)]
        limit: Option<u32>,
    },
    /// Request cooperative cancellation of one request execution.
    Cancel {
        request: String,
        #[arg(long)]
        yes: bool,
    },
    /// List the open interactive transactions.
    Transactions {
        #[arg(long)]
        all: bool,
        #[arg(long)]
        limit: Option<u32>,
    },
    /// List the open result cursors.
    Cursors {
        #[arg(long)]
        all: bool,
        #[arg(long)]
        limit: Option<u32>,
    },
    /// Abort an open interactive transaction by its handle.
    CancelTx {
        handle: String,
        #[arg(long)]
        yes: bool,
    },
    /// Close another session's result cursor.
    CancelCursor {
        cursor: String,
        #[arg(long)]
        yes: bool,
    },
}
