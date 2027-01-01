//! Replication: profiles, publications, subscriptions, status and the
//! node-to-node protocol requests.

use serde::Deserialize;
use serde_json::{json, Value};
use shamir_client::{ClientError, LostOutcome};
use shamir_query_builder::ddl;
use shamir_query_types::admin::{ReplDirection, ReplMode, ReplScope};
use shamir_query_types::batch::BatchOp;
use shamir_query_types::wire::repl::CURRENT_REPL_PROTO_VER;
use shamir_query_types::wire::{ReplRequest, ReplResponse};

use super::plan::{load, routing, Guard, Plan, Refusal, Reply, Work};
use crate::shell::connect::{request_error, SessionClient};
use crate::shell::output::{self, ShellError};

#[derive(clap::Subcommand)]
pub(in crate::shell) enum ReplicationCli {
    /// List replication subscriptions.
    Subscriptions,
    /// List publications.
    Publications,
    /// The live state of this node's subscriptions.
    Status,
    /// Replication handshake: leader epoch and replicable repositories.
    Hello {
        #[arg(long, value_name = "ID")]
        node_id: String,
    },
    /// One pull of the change journal of a repository.
    Pull {
        database: String,
        repo: String,
        from: u64,
        #[arg(long, default_value_t = 100, value_name = "N")]
        limit: u32,
    },
    /// Create a profile from a document of streams; it replaces none.
    ProfileCreate {
        name: String,
        #[arg(long, value_name = "PATH")]
        file: String,
        #[arg(long)]
        yes: bool,
    },
    ProfileDrop {
        name: String,
        #[arg(long)]
        yes: bool,
    },
    /// Create a publication; it replaces none.
    PublicationCreate {
        name: String,
        /// `DB`, `DB/REPO` or `DB/REPO/TABLE`; repeat for several.
        #[arg(long = "scope", value_name = "SCOPE", required = true)]
        scopes: Vec<String>,
        #[arg(long)]
        yes: bool,
    },
    PublicationDrop {
        name: String,
        #[arg(long)]
        yes: bool,
    },
    SubscriptionCreate {
        name: String,
        upstream: String,
        publication: String,
        profile: String,
        /// Create it stopped.
        #[arg(long)]
        paused: bool,
        #[arg(long)]
        yes: bool,
    },
    SubscriptionDrop {
        name: String,
        /// Also release the quarantine held for this subscription (local
        /// data stays in place; seed data is NOT removed).
        #[arg(long)]
        confirm_quarantine: bool,
        #[arg(long)]
        yes: bool,
    },
    SubscriptionPause {
        name: String,
        #[arg(long)]
        yes: bool,
    },
    SubscriptionResume {
        name: String,
        #[arg(long)]
        yes: bool,
    },
    SubscriptionSetProfile {
        name: String,
        profile: String,
        #[arg(long)]
        yes: bool,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProfileDoc {
    streams: Vec<StreamDoc>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StreamDoc {
    db: String,
    #[serde(default)]
    repo: Option<String>,
    #[serde(default)]
    table: Option<String>,
    #[serde(default)]
    direction: ReplDirection,
    #[serde(default)]
    mode: ReplMode,
}

pub(in crate::shell) enum ReplWork {
    Publications,
    Status,
    Hello {
        node_id: String,
    },
    Pull {
        database: String,
        repo: String,
        from: u64,
        limit: u32,
    },
}

fn scope(db: String, repo: Option<String>, table: Option<String>) -> Result<ReplScope, ShellError> {
    if db.is_empty() || (repo.is_none() && table.is_some()) {
        return Err(ShellError::Usage);
    }
    let mut scope = ddl::repl_scope(db);
    if let Some(repo) = repo {
        scope = scope.repo(repo);
    }
    if let Some(table) = table {
        scope = scope.table(table);
    }
    Ok(scope.build())
}

/// `DB[/REPO[/TABLE]]`.
fn scope_path(text: &str) -> Result<ReplScope, ShellError> {
    let mut parts = text.split('/').map(str::to_owned);
    let (db, repo, table) = (parts.next(), parts.next(), parts.next());
    let empty = [&repo, &table]
        .iter()
        .any(|part| part.as_deref() == Some(""));
    if parts.next().is_some() || empty {
        return Err(ShellError::Usage);
    }
    scope(db.ok_or(ShellError::Usage)?, repo, table)
}

fn repl_plan(id: &'static str, op: &'static str, needs_db: bool, work: ReplWork) -> Plan {
    Plan {
        id,
        op,
        guard: Guard::Read,
        needs_db,
        work: Work::Replication(Box::new(work)),
    }
}

impl ReplicationCli {
    pub(in crate::shell) fn id(&self) -> &'static str {
        match self {
            Self::Subscriptions => "replication subscriptions",
            Self::Publications => "replication publications",
            Self::Status => "replication status",
            Self::Hello { .. } => "replication hello",
            Self::Pull { .. } => "replication pull",
            Self::ProfileCreate { .. } => "replication profile-create",
            Self::ProfileDrop { .. } => "replication profile-drop",
            Self::PublicationCreate { .. } => "replication publication-create",
            Self::PublicationDrop { .. } => "replication publication-drop",
            Self::SubscriptionCreate { .. } => "replication subscription-create",
            Self::SubscriptionDrop { .. } => "replication subscription-drop",
            Self::SubscriptionPause { .. } => "replication subscription-pause",
            Self::SubscriptionResume { .. } => "replication subscription-resume",
            Self::SubscriptionSetProfile { .. } => "replication subscription-set-profile",
        }
    }

    /// Plan everything but `subscriptions`, which the state worker runs.
    pub(in crate::shell) fn plan(self) -> Result<Plan, Refusal> {
        let id = self.id();
        let destroy = |yes, loss: String| Guard::Destroy { yes, loss };
        Ok(match self {
            Self::Subscriptions => return Err(ShellError::Usage.into()),
            Self::Publications => repl_plan(id, "ListPublications", true, ReplWork::Publications),
            Self::Status => repl_plan(id, "ReplicationStatus", true, ReplWork::Status),
            Self::Hello { node_id } => repl_plan(id, "Repl", false, ReplWork::Hello { node_id }),
            Self::Pull {
                database,
                repo,
                from,
                limit,
            } => {
                let work = ReplWork::Pull {
                    database,
                    repo,
                    from,
                    limit,
                };
                repl_plan(id, "Repl", false, work)
            }
            Self::ProfileCreate { name, file, yes } => {
                let mut profile = ddl::replication_profile(name);
                for stream in load::<ProfileDoc>(&file)?.streams {
                    let target = scope(stream.db, stream.repo, stream.table)?;
                    profile = profile.stream(target, stream.direction, stream.mode);
                }
                Plan::admin(
                    id,
                    "CreateReplicationProfile",
                    Guard::Change { yes },
                    profile.build(),
                    Reply::Ack,
                )
            }
            Self::ProfileDrop { name, yes } => {
                let loss = format!("the replication profile {name}");
                let op = ddl::drop_replication_profile(name)
                    .hmac(String::new())
                    .build()
                    .map_err(|_| ShellError::Usage)?;
                let guard = destroy(yes, loss);
                Plan::admin(id, "DropReplicationProfile", guard, op, Reply::Ack)
            }
            Self::PublicationCreate { name, scopes, yes } => {
                let mut publication = ddl::publication(name);
                for text in &scopes {
                    publication = publication.scope(scope_path(text)?);
                }
                Plan::admin(
                    id,
                    "CreatePublication",
                    Guard::Change { yes },
                    publication.build(),
                    Reply::Ack,
                )
            }
            Self::PublicationDrop { name, yes } => {
                let loss = format!(
                    "the publication {name}; running replicas keep receiving, their access ends \
                     with `user replicator NAME off` or without `r` on the repository"
                );
                let op = ddl::drop_publication(name)
                    .hmac(String::new())
                    .build()
                    .map_err(|_| ShellError::Usage)?;
                let guard = destroy(yes, loss);
                Plan::admin(id, "DropPublication", guard, op, Reply::Ack)
            }
            Self::SubscriptionCreate {
                name,
                upstream,
                publication,
                profile,
                paused,
                yes,
            } => {
                let op = if paused {
                    ddl::paused_subscription(name, upstream, publication, profile)
                } else {
                    ddl::subscription(name, upstream, publication, profile)
                };
                let guard = Guard::Change { yes };
                Plan::admin(id, "CreateSubscription", guard, op, Reply::Ack)
            }
            Self::SubscriptionDrop {
                name,
                confirm_quarantine,
                yes,
            } => {
                let loss = format!(
                    "the subscription {name} and its pull position{}",
                    if confirm_quarantine {
                        " (quarantine released; local data stays in place)"
                    } else {
                        ""
                    }
                );
                let mut op = ddl::drop_subscription(name);
                if confirm_quarantine {
                    op = op.confirm_quarantine();
                }
                let op = op
                    .hmac(String::new())
                    .build()
                    .map_err(|_| ShellError::Usage)?;
                let guard = destroy(yes, loss);
                Plan::admin(id, "DropSubscription", guard, op, Reply::Ack)
            }
            Self::SubscriptionPause { name, yes } => {
                alter(id, ddl::alter_subscription(name).pause().build(), yes)?
            }
            Self::SubscriptionResume { name, yes } => {
                alter(id, ddl::alter_subscription(name).resume().build(), yes)?
            }
            Self::SubscriptionSetProfile { name, profile, yes } => {
                let op = ddl::alter_subscription(name).set_profile(profile).build();
                alter(id, op, yes)?
            }
        })
    }
}

fn alter<E>(id: &'static str, op: Result<BatchOp, E>, yes: bool) -> Result<Plan, ShellError> {
    let op = op.map_err(|_| ShellError::Usage)?;
    Ok(Plan::admin(
        id,
        "AlterSubscription",
        Guard::Change { yes },
        op,
        Reply::Ack,
    ))
}

impl ReplWork {
    /// cancel-safe: NO — a cancelled request may remain in flight.
    pub(super) async fn run(
        self,
        client: &SessionClient,
        db: Option<&str>,
    ) -> Result<Value, ShellError> {
        let sdk = client.sdk();
        match self {
            Self::Publications => {
                let receipt = sdk
                    .list_publications(routing(db)?)
                    .await
                    .map_err(request_error)?;
                let publications: Vec<Value> = receipt
                    .publications
                    .iter()
                    .map(|publication| {
                        let scopes: Vec<Value> = publication
                            .scopes
                            .iter()
                            .map(|scope| {
                                json!({
                                    "db": output::sanitize(&scope.db),
                                    "repo": scope.repo.as_ref().and_then(|repo| {
                                        repo.as_deref().map(output::sanitize)
                                    }),
                                    "table": scope.table.as_ref().and_then(|table| {
                                        table.as_deref().map(output::sanitize)
                                    }),
                                })
                            })
                            .collect();
                        json!({
                            "name": output::sanitize(&publication.name),
                            "scopes": scopes,
                        })
                    })
                    .collect();
                Ok(json!({ "publications": publications }))
            }
            Self::Status => {
                let status = sdk
                    .replication_status(routing(db)?, "replication_status")
                    .await
                    .map_err(request_error)?;
                output::serialized(&status)
            }
            Self::Hello { node_id } => {
                let request = ReplRequest::Hello {
                    proto_ver: CURRENT_REPL_PROTO_VER,
                    node_id,
                    capabilities: None,
                };
                match sdk.repl(request).await.map_err(request_error)? {
                    ReplResponse::Hello {
                        leader_epoch,
                        repos,
                    } => Ok(json!({
                        "leader_epoch": leader_epoch.to_string(),
                        "repos": output::serialized(&repos)?,
                    })),
                    other => Err(refused(other)),
                }
            }
            Self::Pull {
                database,
                repo,
                from,
                limit,
            } => {
                let request = ReplRequest::Pull {
                    db: database,
                    repo,
                    from_version: from,
                    limit,
                    wait_ms: None,
                    capabilities: None,
                };
                match sdk.repl(request).await.map_err(request_error)? {
                    ReplResponse::Pull {
                        leader_epoch,
                        events,
                        gap_at,
                        current_version,
                        ..
                    } => Ok(json!({
                        "leader_epoch": leader_epoch.to_string(),
                        "current_version": current_version.to_string(),
                        "gap_at": gap_at.map(|version| version.to_string()),
                        "events_bytes": events.len().to_string(),
                    })),
                    other => Err(refused(other)),
                }
            }
        }
    }
}

fn refused(response: ReplResponse) -> ShellError {
    match response {
        ReplResponse::Error { fault_code, .. } => request_error(ClientError::Server {
            code: fault_code.label().to_owned(),
            outcome: LostOutcome::Unknown,
        }),
        _ => ShellError::Server,
    }
}
