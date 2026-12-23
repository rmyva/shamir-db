//! Interactive transactions: `tx begin`, `tx commit`, `tx rollback`. The
//! `data` commands of the same database run inside the open one.

use serde_json::{json, Value};
use shamir_client::CommitResult;
use shamir_query_types::batch::{VisibilityPendingReason, VisibilityState};

use super::document::IsolationArg;
use crate::shell::commands::manage::{Guard, Plan, Work};
use crate::shell::connect::{request_error, SessionClient};
use crate::shell::output::{self, ShellError};

/// The open transaction of an interactive session.
#[derive(Debug, Clone)]
pub(in crate::shell) struct OpenTx {
    pub(super) db: String,
    pub(super) handle: u64,
}

#[derive(clap::Subcommand)]
pub(in crate::shell) enum TxCli {
    Begin {
        database: String,
        repo: String,
        #[arg(long, value_enum, value_name = "LEVEL")]
        isolation: Option<IsolationArg>,
    },
    Commit {
        #[arg(long)]
        yes: bool,
    },
    Rollback {
        #[arg(long)]
        yes: bool,
    },
}

pub(in crate::shell) enum TxWork {
    Begin {
        database: String,
        repo: String,
        isolation: Option<IsolationArg>,
    },
    Commit,
    Rollback,
}

impl TxCli {
    pub(in crate::shell) fn id(&self) -> &'static str {
        match self {
            Self::Begin { .. } => "tx begin",
            Self::Commit { .. } => "tx commit",
            Self::Rollback { .. } => "tx rollback",
        }
    }

    pub(in crate::shell) fn plan(self) -> Plan {
        let id = self.id();
        let (op, guard, work) = match self {
            Self::Begin {
                database,
                repo,
                isolation,
            } => (
                "TxBegin",
                Guard::Read,
                TxWork::Begin {
                    database,
                    repo,
                    isolation,
                },
            ),
            Self::Commit { yes } => ("TxCommit", Guard::Change { yes }, TxWork::Commit),
            Self::Rollback { yes } => (
                "TxRollback",
                Guard::Destroy {
                    yes,
                    loss: "every write staged in the open transaction".to_owned(),
                },
                TxWork::Rollback,
            ),
        };
        Plan {
            id,
            op,
            guard,
            needs_db: false,
            work: Work::Tx(work),
        }
    }
}

impl TxWork {
    /// cancel-safe: NO — a sent commit may still apply.
    pub(in crate::shell) async fn run(
        self,
        client: &SessionClient,
        tx: &mut Option<OpenTx>,
    ) -> Result<Value, ShellError> {
        let sdk = client.sdk();
        match self {
            Self::Begin {
                database,
                repo,
                isolation,
            } => {
                if tx.is_some() {
                    return Err(ShellError::TransactionState);
                }
                let opened = sdk
                    .tx_begin(&database, &repo, isolation.map(IsolationArg::level))
                    .await
                    .map_err(request_error)?;
                *tx = Some(OpenTx {
                    db: database,
                    handle: opened.tx_handle,
                });
                Ok(json!({
                    "tx_handle": opened.tx_handle.to_string(),
                    "snapshot_version": opened.snapshot_version.to_string(),
                    "isolation": output::sanitize(opened.isolation.as_str()),
                }))
            }
            Self::Commit => {
                let open = tx.take().ok_or(ShellError::TransactionState)?;
                let sent = sdk.tx_commit(&open.db, open.handle, None).await;
                let CommitResult::Committed {
                    transaction,
                    visibility,
                } = match sent {
                    Ok(committed) => committed,
                    Err(error) => {
                        let failure = request_error(error);
                        // The server still holds it: keep it for `tx rollback`.
                        if failure == ShellError::TransactionRollbackOnly {
                            *tx = Some(open);
                        }
                        return Err(failure);
                    }
                };
                Ok(json!({
                    "committed": true,
                    "tx_id": transaction.tx_id.to_string(),
                    "visibility": visibility_value(visibility),
                }))
            }
            Self::Rollback => {
                let open = tx.take().ok_or(ShellError::TransactionState)?;
                sdk.tx_rollback(&open.db, open.handle)
                    .await
                    .map_err(request_error)?;
                Ok(json!({ "rolled_back": true }))
            }
        }
    }
}

pub(in crate::shell) fn visibility_value(state: VisibilityState) -> Value {
    match state {
        VisibilityState::Visible => json!("visible"),
        VisibilityState::Pending {
            visible_through,
            blocking_version,
            reason,
        } => json!({
            "pending": match reason {
                VisibilityPendingReason::Timeout => "timeout",
                VisibilityPendingReason::ReopenRequired => "reopen_required",
            },
            "visible_through": visible_through.to_string(),
            "blocking_version": blocking_version.to_string(),
        }),
    }
}
