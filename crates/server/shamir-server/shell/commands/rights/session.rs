//! `logout` and `kick`: ending sessions over the typed client methods
//! (`Client::logout`, `Client::kick_sessions`).

use serde_json::{json, Value};

use crate::shell::connect::SessionClient;
use crate::shell::output::ShellError;

const MAX_USER_BYTES: usize = 64;

/// Longest accepted session handle in decimal digits.
const MAX_HANDLE_DIGITS: usize = 20;

/// Session-ending commands.
#[derive(Debug, Clone)]
pub(in crate::shell) enum SessionCommand {
    /// `logout [--others] [--yes]`
    Logout { others: bool, yes: bool },
    /// `kick USER [--session HANDLE] [--yes]`
    Kick {
        user: String,
        session: Option<String>,
        yes: bool,
    },
}

impl SessionCommand {
    /// Stable command id (JSON v1 `command` field, §5).
    pub(in crate::shell) fn id(&self) -> &'static str {
        match self {
            SessionCommand::Logout { .. } => "logout",
            SessionCommand::Kick { .. } => "kick",
        }
    }

    /// Wire operation label (JSON v1 `op` field, §5).
    pub(in crate::shell) fn op(&self) -> &'static str {
        match self {
            SessionCommand::Logout { .. } => "Logout",
            SessionCommand::Kick { .. } => "KickSessions",
        }
    }

    /// An explicit `--yes`; both commands end sessions and are confirmed.
    pub(in crate::shell) fn yes(&self) -> bool {
        match self {
            SessionCommand::Logout { yes, .. } | SessionCommand::Kick { yes, .. } => *yes,
        }
    }

    /// Pre-connection validation of the `kick` arguments.
    pub(in crate::shell) fn validate(&self) -> Result<(), ShellError> {
        match self {
            SessionCommand::Logout { .. } => Ok(()),
            SessionCommand::Kick { user, session, .. } => {
                if user.is_empty()
                    || user.len() > MAX_USER_BYTES
                    || user.chars().any(char::is_control)
                {
                    return Err(ShellError::Usage);
                }
                session.as_deref().map(parse_handle).transpose().map(|_| ())
            }
        }
    }

    /// Execute the command. `logout` consumes the client: the session is over.
    /// cancel-safe: NO — the sessions may already be ended.
    pub(in crate::shell) async fn execute(
        &self,
        client: SessionClient,
    ) -> (Option<SessionClient>, Result<Value, ShellError>) {
        match self {
            SessionCommand::Logout { others, .. } => {
                (None, client.logout(*others).await.map(ended))
            }
            SessionCommand::Kick { user, session, .. } => {
                let outcome = match session.as_deref().map(parse_handle).transpose() {
                    Ok(handle) => client.kick_sessions(user, handle).await.map(ended),
                    Err(error) => Err(error),
                };
                (Some(client), outcome)
            }
        }
    }
}

/// The `session_handle` that `activity sessions` shows: ASCII decimal digits.
fn parse_handle(text: &str) -> Result<u64, ShellError> {
    if text.is_empty()
        || text.len() > MAX_HANDLE_DIGITS
        || !text.bytes().all(|byte| byte.is_ascii_digit())
    {
        return Err(ShellError::Usage);
    }
    text.parse::<u64>().map_err(|_| ShellError::Usage)
}

fn ended(count: u32) -> Value {
    json!({ "sessions_ended": count.to_string() })
}

#[cfg(test)]
#[path = "../../tests/session_tests.rs"]
mod session_tests;
