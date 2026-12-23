//! REST session commands (design `auth-key-session.md` §5): `rest ping` and
//! `rest count`. Each opens a REST session over the login's connection for
//! the given authority and uses it over HTTPS; a lost reply is never resent.

use serde_json::{json, Value};
use shamir_query_builder::batch::Batch;
use shamir_query_builder::select::count_all;
use shamir_query_builder::Query;

use super::command::{project_count, take_result};
use crate::shell::connect::{request_error, SessionClient};
use crate::shell::output::{self, ShellError};

/// Longest accepted `--authority`.
const MAX_AUTHORITY_BYTES: usize = 261;

/// Response alias of the single count query.
const RESULT_ALIAS: &str = "result";

/// REST session commands.
#[derive(Debug, Clone)]
pub(in crate::shell) enum RestCommand {
    /// `rest ping --authority HOST:PORT`
    Ping { authority: String },
    /// `rest count DATABASE REPO TABLE --authority HOST:PORT`
    Count {
        authority: String,
        db: String,
        repo: String,
        table: String,
    },
}

impl RestCommand {
    /// Stable space-separated command id (JSON v1 `command` field, §5).
    pub(in crate::shell) fn id(&self) -> &'static str {
        match self {
            RestCommand::Ping { .. } => "rest ping",
            RestCommand::Count { .. } => "rest count",
        }
    }

    /// Wire operation label (JSON v1 `op` field, §5).
    pub(in crate::shell) fn op(&self) -> &'static str {
        match self {
            RestCommand::Ping { .. } => "RestPing",
            RestCommand::Count { .. } => "Read",
        }
    }

    fn authority(&self) -> &str {
        match self {
            RestCommand::Ping { authority } | RestCommand::Count { authority, .. } => authority,
        }
    }

    /// Refuse a malformed authority before any dial.
    pub(in crate::shell) fn validate(&self) -> Result<(), ShellError> {
        let authority = self.authority();
        let canonical = !authority.is_empty()
            && authority.len() <= MAX_AUTHORITY_BYTES
            && authority.bytes().all(|b| {
                b.is_ascii_lowercase()
                    || b.is_ascii_digit()
                    || matches!(b, b':' | b'.' | b'-' | b'[' | b']')
            });
        canonical.then_some(()).ok_or(ShellError::Usage)
    }

    /// cancel-safe: NO — a sent request may still execute; it is not resent.
    pub(in crate::shell) async fn execute(
        &self,
        client: &SessionClient,
    ) -> Result<Value, ShellError> {
        let rest = client.open_rest_session(self.authority()).await?;
        match self {
            RestCommand::Ping { authority } => {
                rest.ping().await.map_err(request_error)?;
                Ok(json!({ "ok": true, "authority": output::sanitize(authority) }))
            }
            RestCommand::Count {
                db, repo, table, ..
            } => {
                let query = Query::with_repo(repo.clone(), table.clone())
                    .select([count_all(0)])
                    .build()
                    .map_err(|_| ShellError::Usage)?;
                let mut batch = Batch::new();
                let handle = batch.query(RESULT_ALIAS, query);
                let request = batch.try_build().map_err(|_| ShellError::Usage)?;
                let response = client
                    .rest_execute(&rest, db, request)
                    .await
                    .map_err(request_error)?;
                let payload = project_count(&take_result(response, handle.slot())?)?;
                client.check_catalogue_output(&payload)?;
                Ok(payload)
            }
        }
    }
}
