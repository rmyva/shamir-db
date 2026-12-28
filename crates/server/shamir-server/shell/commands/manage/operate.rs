//! Operator tools: shape statistics, journal holds, DDL operation status,
//! the change journal and visibility waits.

use serde_json::{json, Value};
use shamir_client::VisibilityWait;
use shamir_query_types::admin::shape_stats::{ListShapeStatsReq, ResetShapeStatsReq};
use shamir_query_types::admin::JournalHoldInfo;
use shamir_types::types::record_id::RecordId;

use super::plan::{routing, Guard, Plan, Refusal, Work};
use crate::shell::commands::data::visibility_value;
use crate::shell::connect::{request_error, SessionClient};
use crate::shell::output::{self, ShellError};

/// Longest bounded visibility wait; the per-command deadline must outlast it.
const MAX_WAIT_MS: u64 = 50_000;

/// Wait applied without `--timeout-ms`.
const DEFAULT_WAIT_MS: u64 = 10_000;

#[derive(clap::Subcommand)]
pub(in crate::shell) enum ShapesCli {
    /// Per-shape execution statistics of one repository.
    List {
        repo: String,
        #[arg(long, value_name = "N")]
        limit: Option<u32>,
    },
    /// Wipe them.
    Reset {
        repo: String,
        #[arg(long)]
        yes: bool,
    },
}

#[derive(clap::Subcommand)]
pub(in crate::shell) enum HoldsCli {
    /// Journal holds of one repository, kept for replicas' first loads.
    List { repo: String },
    /// Cancel one, by its listed id.
    Cancel {
        repo: String,
        id: String,
        #[arg(long)]
        yes: bool,
    },
}

#[derive(clap::Subcommand)]
pub(in crate::shell) enum DdlCli {
    /// The state of a DDL operation by its `op_id`.
    Status {
        repo: String,
        table: String,
        op_id: String,
    },
}

pub(in crate::shell) enum OperateWork {
    ShapesList {
        repo: String,
        limit: Option<u32>,
    },
    ShapesReset {
        repo: String,
    },
    HoldsList {
        repo: String,
    },
    HoldsCancel {
        repo: String,
        id: String,
    },
    DdlStatus {
        repo: String,
        table: String,
        op_id: String,
    },
    Changes {
        repo: String,
        from: u64,
        limit: Option<u64>,
        incarnations: bool,
    },
    Wait {
        repo: String,
        version: u64,
        timeout_ms: u64,
    },
}

fn operate_plan(id: &'static str, op: &'static str, guard: Guard, work: OperateWork) -> Plan {
    Plan {
        id,
        op,
        guard,
        needs_db: true,
        work: Work::Operate(Box::new(work)),
    }
}

/// `changes REPO FROM`: the change journal after a version.
pub(in crate::shell) fn plan_changes(
    repo: String,
    from: u64,
    limit: Option<u64>,
    incarnations: bool,
) -> Plan {
    let work = OperateWork::Changes {
        repo,
        from,
        limit,
        incarnations,
    };
    operate_plan("changes", "ChangesSince", Guard::Read, work)
}

/// `wait REPO VERSION`: until the version is visible, or the bound passes.
pub(in crate::shell) fn plan_wait(
    repo: String,
    version: u64,
    timeout_ms: Option<u64>,
) -> Result<Plan, Refusal> {
    let timeout_ms = timeout_ms.unwrap_or(DEFAULT_WAIT_MS);
    if timeout_ms > MAX_WAIT_MS {
        return Err(ShellError::Usage.into());
    }
    let work = OperateWork::Wait {
        repo,
        version,
        timeout_ms,
    };
    Ok(operate_plan("wait", "WaitForVisibility", Guard::Read, work))
}

impl ShapesCli {
    pub(in crate::shell) fn id(&self) -> &'static str {
        match self {
            Self::List { .. } => "shapes list",
            Self::Reset { .. } => "shapes reset",
        }
    }

    pub(in crate::shell) fn plan(self) -> Result<Plan, Refusal> {
        let id = self.id();
        Ok(match self {
            Self::List { repo, limit } => {
                if limit == Some(0) {
                    return Err(ShellError::Usage.into());
                }
                let work = OperateWork::ShapesList { repo, limit };
                operate_plan(id, "ListShapeStats", Guard::Read, work)
            }
            Self::Reset { repo, yes } => {
                let loss = format!("the query-shape statistics of the repository {repo}");
                let guard = Guard::Destroy { yes, loss };
                let work = OperateWork::ShapesReset { repo };
                operate_plan(id, "ResetShapeStats", guard, work)
            }
        })
    }
}

impl HoldsCli {
    pub(in crate::shell) fn id(&self) -> &'static str {
        match self {
            Self::List { .. } => "holds list",
            Self::Cancel { .. } => "holds cancel",
        }
    }

    pub(in crate::shell) fn plan(self) -> Result<Plan, Refusal> {
        let id = self.id();
        Ok(match self {
            Self::List { repo } => {
                let work = OperateWork::HoldsList { repo };
                operate_plan(id, "ListJournalHolds", Guard::Read, work)
            }
            Self::Cancel {
                repo,
                id: hold,
                yes,
            } => {
                let loss = format!(
                    "the journal the hold keeps in the repository {repo}; its replica may need \
                     a new seed"
                );
                let guard = Guard::Destroy { yes, loss };
                let work = OperateWork::HoldsCancel { repo, id: hold };
                operate_plan(id, "CancelJournalHold", guard, work)
            }
        })
    }
}

impl DdlCli {
    pub(in crate::shell) fn id(&self) -> &'static str {
        match self {
            Self::Status { .. } => "ddl status",
        }
    }

    pub(in crate::shell) fn plan(self) -> Result<Plan, Refusal> {
        let id = self.id();
        match self {
            Self::Status { repo, table, op_id } => {
                if op_id.parse::<RecordId>().is_err() {
                    return Err(ShellError::InvalidRecordId.into());
                }
                let work = OperateWork::DdlStatus { repo, table, op_id };
                Ok(operate_plan(id, "GetDdlOpStatus", Guard::Read, work))
            }
        }
    }
}

impl OperateWork {
    /// cancel-safe: NO — a sent reset may still execute.
    pub(super) async fn run(
        self,
        client: &SessionClient,
        db: Option<&str>,
    ) -> Result<Value, ShellError> {
        let db = routing(db)?;
        let sdk = client.sdk();
        match self {
            Self::ShapesList { repo, limit } => {
                let page = sdk
                    .list_shape_stats(db, ListShapeStatsReq { repo, limit })
                    .await
                    .map_err(request_error)?;
                output::serialized(&page)
            }
            Self::ShapesReset { repo } => {
                sdk.reset_shape_stats(db, ResetShapeStatsReq { repo })
                    .await
                    .map_err(request_error)?;
                Ok(json!({ "ok": true }))
            }
            Self::HoldsList { repo } => {
                let holds = sdk
                    .list_journal_holds(db, &repo)
                    .await
                    .map_err(request_error)?;
                Ok(json!({ "holds": holds.iter().map(hold_row).collect::<Vec<_>>() }))
            }
            Self::HoldsCancel { repo, id } => {
                sdk.cancel_journal_hold(db, &repo, &id)
                    .await
                    .map_err(request_error)?;
                Ok(json!({ "ok": true }))
            }
            Self::DdlStatus { repo, table, op_id } => {
                let status = sdk
                    .get_ddl_op_status(db, &repo, &table, &op_id)
                    .await
                    .map_err(request_error)?;
                Ok(json!({
                    "found": status.is_some(),
                    "status": output::serialized(&status)?,
                }))
            }
            Self::Changes {
                repo,
                from,
                limit,
                incarnations,
            } => {
                let changes = if incarnations {
                    sdk.changes_since_with_incarnations(db, &repo, from, limit)
                        .await
                        .map(|(changes, _)| changes)
                } else {
                    sdk.changes_since(db, &repo, from, limit).await
                }
                .map_err(request_error)?;
                output::serialized(&changes)
            }
            Self::Wait {
                repo,
                version,
                timeout_ms,
            } => {
                let wait = VisibilityWait::Bounded { timeout_ms };
                let state = sdk
                    .wait_for_visibility(db, &repo, version, wait)
                    .await
                    .map_err(request_error)?;
                Ok(json!({ "visibility": visibility_value(state) }))
            }
        }
    }
}

/// One hold; the names come from the server and the follower.
fn hold_row(hold: &JournalHoldInfo) -> Value {
    let text = |value: &Option<String>| value.as_deref().map(output::sanitize);
    json!({
        "id": output::sanitize(&hold.id),
        "account": text(&hold.account),
        "follower_id": text(&hold.follower_id),
        "node_id": text(&hold.node_id),
        "floor": hold.floor,
        "expires_in_secs": hold.expires_in_secs,
    })
}
