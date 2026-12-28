//! Databases, repositories, tables, indexes and schema rules.

use serde_json::{json, Value};
use shamir_query_builder::ddl;
use shamir_query_types::admin::{BufferConfigDto, BufferConfigPatch, PurgeScope, Retention};
use shamir_query_types::durability::DurabilityOverride;
use shamir_query_types::read::receipts::BufferConfigReceipt;

use super::named::{AnyName, DdlWork, IndexSpec};
use super::plan::{load, Guard, Plan, Refusal, Reply, Work};
use super::schema::{RuleDoc, SchemaDoc, TableDoc};
use crate::shell::commands::data::document::field_path;
use crate::shell::connect::{request_error, SessionClient};
use crate::shell::output::{self, ShellError};

#[derive(clap::Subcommand)]
pub(in crate::shell) enum DbCli {
    /// List databases.
    List,
    Create {
        name: String,
        #[arg(long)]
        if_not_exists: bool,
        #[arg(long)]
        yes: bool,
    },
    Rename {
        name: String,
        to: String,
        #[arg(long)]
        yes: bool,
    },
    Drop {
        name: String,
        /// Drop a database that still holds repositories.
        #[arg(long)]
        cascade: bool,
        #[arg(long)]
        if_exists: bool,
        #[arg(long)]
        yes: bool,
    },
}

#[derive(clap::Subcommand)]
pub(in crate::shell) enum RepoCli {
    /// List repositories.
    List,
    /// Describe repository durability.
    Describe { repo: String },
    Create {
        name: String,
        #[arg(long, value_name = "ENGINE")]
        engine: Option<String>,
        /// Durability override document.
        #[arg(long, value_name = "PATH")]
        durability_file: Option<String>,
        #[arg(long)]
        if_not_exists: bool,
        #[arg(long)]
        yes: bool,
    },
    Rename {
        name: String,
        to: String,
        #[arg(long)]
        yes: bool,
    },
    Drop {
        name: String,
        #[arg(long)]
        cascade: bool,
        #[arg(long)]
        if_exists: bool,
        #[arg(long)]
        yes: bool,
    },
    /// Change the durability override.
    Alter {
        name: String,
        #[arg(long, value_name = "PATH")]
        file: String,
        #[arg(long)]
        yes: bool,
    },
}

#[derive(clap::Subcommand)]
pub(in crate::shell) enum TableCli {
    /// List tables of a repository.
    List { repo: String },
    /// Describe a table.
    Describe { repo: String, table: String },
    /// Show a table schema.
    Schema { repo: String, table: String },
    Create {
        repo: String,
        table: String,
        /// Schema and retention document.
        #[arg(long, value_name = "PATH")]
        file: Option<String>,
        #[arg(long)]
        if_not_exists: bool,
        #[arg(long)]
        yes: bool,
    },
    Rename {
        repo: String,
        table: String,
        to: String,
        #[arg(long)]
        yes: bool,
    },
    Drop {
        repo: String,
        table: String,
        #[arg(long)]
        cascade: bool,
        #[arg(long)]
        if_exists: bool,
        #[arg(long)]
        yes: bool,
    },
    /// Show the buffer configuration.
    Buffer { repo: String, table: String },
    /// Replace the buffer configuration (buffered repositories only).
    BufferSet {
        repo: String,
        table: String,
        #[arg(long, value_name = "PATH")]
        file: String,
        #[arg(long)]
        yes: bool,
    },
    /// Change part of it; config files with removed `flush_*` keys are refused as unknown.
    BufferAlter {
        repo: String,
        table: String,
        #[arg(long, value_name = "PATH")]
        file: String,
        #[arg(long)]
        yes: bool,
    },
    /// Change the history retention policy.
    Retention {
        repo: String,
        table: String,
        #[arg(long, value_name = "S")]
        max_age_secs: Option<u64>,
        #[arg(long, value_name = "N")]
        max_count: Option<u64>,
        #[arg(long, value_name = "N")]
        min_count: Option<u64>,
        /// Keep every version.
        #[arg(long, conflicts_with_all = ["max_age_secs", "max_count", "min_count"])]
        unlimited: bool,
        #[arg(long)]
        yes: bool,
    },
    /// Remove old history versions.
    Purge {
        repo: String,
        table: String,
        #[arg(long, value_name = "S", conflicts_with = "before_ms")]
        older_than_secs: Option<u64>,
        #[arg(long, value_name = "MS")]
        before_ms: Option<u64>,
        #[arg(long)]
        yes: bool,
    },
}

#[derive(clap::Subcommand)]
pub(in crate::shell) enum IndexCli {
    /// List indexes of a table.
    List {
        repo: String,
        table: String,
    },
    Create(Box<IndexCreate>),
    Rename {
        repo: String,
        table: String,
        name: String,
        to: String,
        #[arg(long)]
        yes: bool,
    },
    Drop {
        repo: String,
        table: String,
        name: String,
        #[arg(long)]
        if_exists: bool,
        #[arg(long)]
        yes: bool,
    },
}

#[derive(clap::Args)]
pub(in crate::shell) struct IndexCreate {
    #[command(flatten)]
    spec: IndexSpec,
    #[arg(long)]
    yes: bool,
}

#[derive(clap::Subcommand)]
pub(in crate::shell) enum SchemaCli {
    /// Replace every rule of a table.
    Set {
        repo: String,
        table: String,
        #[arg(long, value_name = "PATH")]
        file: String,
        #[arg(long)]
        yes: bool,
    },
    /// Add or replace one rule.
    Add {
        repo: String,
        table: String,
        #[arg(long, value_name = "PATH")]
        file: String,
        #[arg(long)]
        yes: bool,
    },
    /// Remove the rule of one field path.
    Remove {
        repo: String,
        table: String,
        path: String,
        #[arg(long)]
        yes: bool,
    },
}

/// The buffer configuration of one table.
pub(in crate::shell) enum BufferWork {
    Get {
        repo: String,
        table: String,
    },
    Set {
        repo: String,
        table: String,
        config: BufferConfigDto,
    },
    Alter {
        repo: String,
        table: String,
        patch: BufferConfigPatch,
    },
}

fn ddl_plan(id: &'static str, op: &'static str, guard: Guard, work: DdlWork) -> Plan {
    Plan {
        id,
        op,
        guard,
        needs_db: true,
        work: Work::Ddl(Box::new(work)),
    }
}

fn buffer_plan(id: &'static str, op: &'static str, guard: Guard, work: BufferWork) -> Plan {
    Plan {
        id,
        op,
        guard,
        needs_db: true,
        work: Work::Buffer(Box::new(work)),
    }
}

impl DbCli {
    pub(in crate::shell) fn id(&self) -> &'static str {
        match self {
            Self::List => "db list",
            Self::Create { .. } => "db create",
            Self::Rename { .. } => "db rename",
            Self::Drop { .. } => "db drop",
        }
    }

    /// Plan a change; `db list` belongs to the catalogue worker.
    pub(in crate::shell) fn plan(self) -> Result<Plan, Refusal> {
        let id = self.id();
        Ok(match self {
            Self::List => return Err(ShellError::Usage.into()),
            Self::Create {
                name,
                if_not_exists,
                yes,
            } => {
                let mut create = ddl::create_db(name);
                if if_not_exists {
                    create = create.if_not_exists();
                }
                let guard = Guard::Change { yes };
                Plan::admin(id, "CreateDb", guard, create.build(), Reply::Ack)
            }
            Self::Rename { name, to, yes } => Plan::admin(
                id,
                "RenameDb",
                Guard::Change { yes },
                ddl::rename_db(name, to).build(),
                Reply::Ack,
            ),
            Self::Drop {
                name,
                cascade,
                if_exists,
                yes,
            } => {
                let contents = if cascade {
                    "with every repository, table, index, record and version in it"
                } else {
                    "(the server refuses while it holds repositories)"
                };
                let loss = format!("the database {name} {contents}");
                let mut drop = ddl::drop_db(name).hmac(String::new());
                if cascade {
                    drop = drop.cascade();
                }
                if if_exists {
                    drop = drop.if_exists();
                }
                Plan::admin(
                    id,
                    "DropDb",
                    Guard::Destroy { yes, loss },
                    drop.build().map_err(|_| ShellError::Usage)?,
                    Reply::Ack,
                )
            }
        })
    }
}

impl RepoCli {
    pub(in crate::shell) fn id(&self) -> &'static str {
        match self {
            Self::List => "repo list",
            Self::Describe { .. } => "repo describe",
            Self::Create { .. } => "repo create",
            Self::Rename { .. } => "repo rename",
            Self::Drop { .. } => "repo drop",
            Self::Alter { .. } => "repo alter",
        }
    }

    /// Plan a change; the views belong to the catalogue worker.
    pub(in crate::shell) fn plan(self) -> Result<Plan, Refusal> {
        let id = self.id();
        Ok(match self {
            Self::List | Self::Describe { .. } => return Err(ShellError::Usage.into()),
            Self::Create {
                name,
                engine,
                durability_file,
                if_not_exists,
                yes,
            } => {
                let mut create = ddl::create_repo(name);
                if let Some(engine) = engine {
                    create = create.engine(engine);
                }
                if let Some(path) = durability_file {
                    create = create.durability(load::<DurabilityOverride>(&path)?);
                }
                if if_not_exists {
                    create = create.if_not_exists();
                }
                let guard = Guard::Change { yes };
                Plan::admin(id, "CreateRepo", guard, create.build(), Reply::Ack)
            }
            Self::Rename { name, to, yes } => Plan::admin(
                id,
                "RenameRepo",
                Guard::Change { yes },
                ddl::rename_repo(name, to).build(),
                Reply::Ack,
            ),
            Self::Drop {
                name,
                cascade,
                if_exists,
                yes,
            } => {
                let contents = if cascade {
                    "with every table, record, index, history version and journal entry in it"
                } else {
                    "(the server refuses while it holds tables)"
                };
                let loss = format!("the repository {name} of the profile database {contents}");
                let mut drop = ddl::drop_repo(name).hmac(String::new());
                if cascade {
                    drop = drop.cascade();
                }
                if if_exists {
                    drop = drop.if_exists();
                }
                Plan::admin(
                    id,
                    "DropRepo",
                    Guard::Destroy { yes, loss },
                    drop.build().map_err(|_| ShellError::Usage)?,
                    Reply::Ack,
                )
            }
            Self::Alter { name, file, yes } => {
                let durability = load::<DurabilityOverride>(&file)?;
                Plan::admin(
                    id,
                    "AlterRepo",
                    Guard::Change { yes },
                    ddl::alter_repo(name).durability(Some(durability)).build(),
                    Reply::Ack,
                )
            }
        })
    }
}

impl TableCli {
    pub(in crate::shell) fn id(&self) -> &'static str {
        match self {
            Self::List { .. } => "table list",
            Self::Describe { .. } => "table describe",
            Self::Schema { .. } => "table schema",
            Self::Create { .. } => "table create",
            Self::Rename { .. } => "table rename",
            Self::Drop { .. } => "table drop",
            Self::Buffer { .. } => "table buffer",
            Self::BufferSet { .. } => "table buffer-set",
            Self::BufferAlter { .. } => "table buffer-alter",
            Self::Retention { .. } => "table retention",
            Self::Purge { .. } => "table purge",
        }
    }

    /// Plan a change; the views belong to the catalogue worker.
    pub(in crate::shell) fn plan(self) -> Result<Plan, Refusal> {
        let id = self.id();
        Ok(match self {
            Self::List { .. } | Self::Describe { .. } | Self::Schema { .. } => {
                return Err(ShellError::Usage.into())
            }
            Self::Create {
                repo,
                table,
                file,
                if_not_exists,
                yes,
            } => {
                let doc = match file {
                    Some(path) => load::<TableDoc>(&path)?,
                    None => TableDoc::default(),
                };
                let work = DdlWork::CreateTable {
                    repo,
                    table,
                    if_not_exists,
                    doc,
                };
                ddl_plan(id, "CreateTable", Guard::Change { yes }, work)
            }
            Self::Rename {
                repo,
                table,
                to,
                yes,
            } => Plan::admin(
                id,
                "RenameTable",
                Guard::Change { yes },
                ddl::rename_table(table, to).repo(repo).build(),
                Reply::Ack,
            ),
            Self::Drop {
                repo,
                table,
                cascade,
                if_exists,
                yes,
            } => {
                let loss = format!(
                    "the table {repo}/{table} of the profile database: all of its records, \
                     indexes, history and schema"
                );
                let mut drop = ddl::drop_table(table).repo(repo).hmac(String::new());
                if cascade {
                    drop = drop.cascade();
                }
                if if_exists {
                    drop = drop.if_exists();
                }
                Plan::admin(
                    id,
                    "DropTable",
                    Guard::Destroy { yes, loss },
                    drop.build().map_err(|_| ShellError::Usage)?,
                    Reply::Ack,
                )
            }
            Self::Buffer { repo, table } => buffer_plan(
                id,
                "GetBufferConfig",
                Guard::Read,
                BufferWork::Get { repo, table },
            ),
            Self::BufferSet {
                repo,
                table,
                file,
                yes,
            } => {
                let config = load::<BufferConfigDto>(&file)?;
                buffer_plan(
                    id,
                    "SetBufferConfig",
                    Guard::Change { yes },
                    BufferWork::Set {
                        repo,
                        table,
                        config,
                    },
                )
            }
            Self::BufferAlter {
                repo,
                table,
                file,
                yes,
            } => {
                let patch = load::<BufferConfigPatch>(&file)?;
                buffer_plan(
                    id,
                    "AlterBufferConfig",
                    Guard::Change { yes },
                    BufferWork::Alter { repo, table, patch },
                )
            }
            Self::Retention {
                repo,
                table,
                max_age_secs,
                max_count,
                min_count,
                unlimited,
                yes,
            } => {
                if !unlimited && (max_age_secs, max_count, min_count) == (None, None, None) {
                    return Err(ShellError::Usage.into());
                }
                let retention = Retention {
                    max_age_secs,
                    max_count,
                    min_count,
                };
                let loss = format!(
                    "history versions of {repo}/{table} that the new retention no longer keeps"
                );
                let guard = if unlimited {
                    Guard::Change { yes }
                } else {
                    Guard::Destroy { yes, loss }
                };
                let set = ddl::set_retention(table, retention)
                    .repo(repo)
                    .hmac(String::new())
                    .build()
                    .map_err(|_| ShellError::Usage)?;
                Plan::admin(id, "SetRetention", guard, set, Reply::Ack)
            }
            Self::Purge {
                repo,
                table,
                older_than_secs,
                before_ms,
                yes,
            } => {
                let (scope, range) = match (older_than_secs, before_ms) {
                    (Some(age_secs), None) => (
                        PurgeScope::OlderThanAge { age_secs },
                        format!("older than {age_secs} seconds"),
                    ),
                    (None, Some(timestamp)) => (
                        PurgeScope::OlderThan { timestamp },
                        format!("written before {timestamp} ms since the epoch"),
                    ),
                    _ => return Err(ShellError::Usage.into()),
                };
                let loss = format!(
                    "every history version of {repo}/{table} {range}; current records stay"
                );
                let purge = ddl::purge_history(table, scope)
                    .repo(repo)
                    .hmac(String::new())
                    .build()
                    .map_err(|_| ShellError::Usage)?;
                let guard = Guard::Destroy { yes, loss };
                Plan::admin(id, "PurgeHistory", guard, purge, Reply::Ack)
            }
        })
    }
}

impl IndexCli {
    pub(in crate::shell) fn id(&self) -> &'static str {
        match self {
            Self::List { .. } => "index list",
            Self::Create(_) => "index create",
            Self::Rename { .. } => "index rename",
            Self::Drop { .. } => "index drop",
        }
    }

    /// Plan a change; `index list` belongs to the catalogue worker.
    pub(in crate::shell) fn plan(self) -> Result<Plan, Refusal> {
        let id = self.id();
        Ok(match self {
            Self::List { .. } => return Err(ShellError::Usage.into()),
            Self::Create(create) => {
                let IndexCreate { spec, yes } = *create;
                spec.build(&AnyName).map_err(|error| Refusal {
                    error: ShellError::Usage,
                    detail: Some(error.to_string()),
                })?;
                let work = DdlWork::CreateIndex(Box::new(spec));
                ddl_plan(id, "CreateIndex", Guard::Change { yes }, work)
            }
            Self::Rename {
                repo,
                table,
                name,
                to,
                yes,
            } => Plan::admin(
                id,
                "RenameIndex",
                Guard::Change { yes },
                ddl::rename_index(table, name, to).repo(repo).build(),
                Reply::Ack,
            ),
            Self::Drop {
                repo,
                table,
                name,
                if_exists,
                yes,
            } => {
                let loss = format!("the index {name} of {repo}/{table}; its records stay");
                let mut drop = ddl::drop_index(name, table).repo(repo).hmac(String::new());
                if if_exists {
                    drop = drop.if_exists();
                }
                Plan::admin(
                    id,
                    "DropIndex",
                    Guard::Destroy { yes, loss },
                    drop.build().map_err(|_| ShellError::Usage)?,
                    Reply::Ack,
                )
            }
        })
    }
}

impl SchemaCli {
    pub(in crate::shell) fn id(&self) -> &'static str {
        match self {
            Self::Set { .. } => "schema set",
            Self::Add { .. } => "schema add",
            Self::Remove { .. } => "schema remove",
        }
    }

    pub(in crate::shell) fn plan(self) -> Result<Plan, Refusal> {
        let id = self.id();
        Ok(match self {
            Self::Set {
                repo,
                table,
                file,
                yes,
            } => {
                let doc = load::<SchemaDoc>(&file)?;
                let work = DdlWork::SetSchema { repo, table, doc };
                ddl_plan(id, "SetTableSchema", Guard::Change { yes }, work)
            }
            Self::Add {
                repo,
                table,
                file,
                yes,
            } => {
                let rule = Box::new(load::<RuleDoc>(&file)?);
                let work = DdlWork::AddRule { repo, table, rule };
                ddl_plan(id, "AddSchemaRule", Guard::Change { yes }, work)
            }
            Self::Remove {
                repo,
                table,
                path,
                yes,
            } => {
                let path = field_path(&path).map_err(|_| ShellError::Usage)?;
                let work = DdlWork::RemoveRule { repo, table, path };
                ddl_plan(id, "RemoveSchemaRule", Guard::Change { yes }, work)
            }
        })
    }
}

impl BufferWork {
    /// cancel-safe: NO — the configuration may already be changed.
    pub(super) async fn run(self, client: &SessionClient, db: &str) -> Result<Value, ShellError> {
        let sdk = client.sdk();
        let receipt = match self {
            Self::Get { repo, table } => sdk.get_buffer_config(db, &repo, &table).await,
            Self::Set {
                repo,
                table,
                config,
            } => sdk.set_buffer_config(db, &repo, &table, config).await,
            Self::Alter { repo, table, patch } => {
                sdk.alter_buffer_config(db, &repo, &table, patch).await
            }
        }
        .map_err(request_error)?;
        buffer_value(receipt)
    }
}

fn buffer_value(receipt: BufferConfigReceipt) -> Result<Value, ShellError> {
    Ok(json!({
        "repo": output::sanitize(&receipt.repo),
        "table": output::sanitize(&receipt.table),
        "config": output::serialized(&receipt.config.flatten())?,
    }))
}
