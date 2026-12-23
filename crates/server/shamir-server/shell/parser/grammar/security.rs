//! Rights, REST-session, authentication-key and password grammar.

#[derive(clap::Subcommand)]
pub(in crate::shell::parser) enum RightsCommand {
    /// Show one access-tree node selected by `PATH`.
    Show { path: String },
}

/// `rest` grammar: every command opens a REST session for `--authority`, the
/// `host[:port]` of the server's REST listener.
#[derive(clap::Subcommand)]
pub(in crate::shell::parser) enum RestCli {
    /// Ping the REST listener.
    Ping {
        #[arg(long, value_name = "HOST:PORT")]
        authority: String,
    },
    /// Count the rows of a table with one stateless REST request.
    Count {
        database: String,
        repo: String,
        table: String,
        #[arg(long, value_name = "HOST:PORT")]
        authority: String,
    },
}

/// `key` grammar: authentication-key administration.
#[derive(clap::Subcommand)]
pub(in crate::shell::parser) enum KeyCli {
    /// List the account's authentication keys.
    List {
        #[arg(long, value_name = "USER")]
        user: Option<String>,
    },
    /// Enroll a new authentication key (fingerprint confirmed before commit).
    Enroll {
        #[arg(long, value_name = "USER")]
        user: Option<String>,
        #[arg(long, value_name = "LABEL", default_value = "")]
        label: String,
        #[arg(long, value_name = "PATH")]
        key_file: Option<String>,
        #[arg(long)]
        yes: bool,
    },
    /// Revoke one authentication key by its key id.
    Revoke {
        kid: String,
        #[arg(long, value_name = "USER")]
        user: Option<String>,
        #[arg(long)]
        yes: bool,
    },
}

/// `password` grammar.
#[derive(clap::Subcommand)]
pub(in crate::shell::parser) enum PasswordCli {
    /// Change the password; both passwords come from the prompt or stdin.
    Change {
        /// `keep_active` or `revoke_all`. Mandatory, but checked after
        /// parsing so that the refusal can explain both values.
        #[arg(long, value_name = "CHOICE")]
        active_keys: Option<String>,
        #[arg(long)]
        yes: bool,
    },
}
