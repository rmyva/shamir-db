//! The `data` grammar and its planning.

use super::document::{parse, read_file, BatchDoc, OpDoc};
use super::watch::WatchWork;
use crate::shell::commands::manage::{Guard, Plan, Refusal, Work};
use crate::shell::output::ShellError;

/// Longest watch: the per-command deadline must outlast it.
const MAX_WATCH_SECONDS: u32 = 50;

/// Most pushes one watch collects.
const MAX_WATCH_EVENTS: u32 = 1000;

/// `data` commands; the database is always explicit. Commands that take a
/// document read `--file`, or standard input in batch mode.
#[derive(clap::Subcommand)]
pub(in crate::shell) enum DataCli {
    /// Count the rows of one table.
    Count {
        database: String,
        repo: String,
        table: String,
    },
    /// First N rows in server scan order (no ordering promise).
    Head {
        database: String,
        repo: String,
        table: String,
        rows: u64,
    },
    /// Exact-key point read; KEY is Base58. SCOPE, the 32-hex-digit
    /// dictionary incarnation, is learned by the client when omitted.
    Get {
        database: String,
        repo: String,
        table: String,
        key: String,
        scope: Option<String>,
    },
    /// Query with a filter, order and limit; `--page-size` reads through a
    /// server cursor, and the document then has no limit or offset.
    Query {
        database: String,
        #[arg(long, value_name = "PATH")]
        file: Option<String>,
        #[arg(long, value_name = "N")]
        page_size: Option<u32>,
    },
    Insert {
        database: String,
        #[arg(long, value_name = "PATH")]
        file: Option<String>,
        #[arg(long)]
        yes: bool,
    },
    Update {
        database: String,
        #[arg(long, value_name = "PATH")]
        file: Option<String>,
        #[arg(long)]
        yes: bool,
    },
    Delete {
        database: String,
        #[arg(long, value_name = "PATH")]
        file: Option<String>,
        #[arg(long)]
        yes: bool,
    },
    Upsert {
        database: String,
        #[arg(long, value_name = "PATH")]
        file: Option<String>,
        #[arg(long)]
        yes: bool,
    },
    /// Several operations in one batch, optionally transactional.
    Apply {
        database: String,
        #[arg(long, value_name = "PATH")]
        file: Option<String>,
        #[arg(long)]
        yes: bool,
    },
    /// Collect the changes of one table for a bounded time.
    Watch {
        database: String,
        repo: String,
        table: String,
        #[arg(long, default_value_t = 1, value_name = "N")]
        events: u32,
        #[arg(long, default_value_t = 10, value_name = "S")]
        seconds: u32,
        #[arg(long)]
        initial: bool,
        /// Name the incarnation of the table on each change.
        #[arg(long)]
        incarnations: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DataKind {
    Query,
    Insert,
    Update,
    Delete,
    Upsert,
    Apply,
}

/// One planned document command.
pub(in crate::shell) struct DataWork {
    pub(super) kind: DataKind,
    pub(super) database: String,
    pub(super) page_size: Option<u32>,
    /// `None` until read from standard input.
    pub(super) doc: Option<BatchDoc>,
}

impl DataCli {
    pub(in crate::shell) fn id(&self) -> &'static str {
        match self {
            Self::Count { .. } => "data count",
            Self::Head { .. } => "data head",
            Self::Get { .. } => "data get",
            Self::Query { .. } => "data query",
            Self::Insert { .. } => "data insert",
            Self::Update { .. } => "data update",
            Self::Delete { .. } => "data delete",
            Self::Upsert { .. } => "data upsert",
            Self::Apply { .. } => "data apply",
            Self::Watch { .. } => "data watch",
        }
    }

    /// Plan a document command or a watch; `count`, `head` and `get` belong
    /// to the state worker.
    pub(in crate::shell) fn plan(self, interactive: bool) -> Result<Plan, Refusal> {
        let id = self.id();
        let (kind, database, file, page_size, yes) = match self {
            Self::Count { .. } | Self::Head { .. } | Self::Get { .. } => {
                return Err(ShellError::Usage.into())
            }
            Self::Watch {
                database,
                repo,
                table,
                events,
                seconds,
                initial,
                incarnations,
            } => {
                if !(1..=MAX_WATCH_EVENTS).contains(&events)
                    || !(1..=MAX_WATCH_SECONDS).contains(&seconds)
                {
                    return Err(ShellError::Usage.into());
                }
                let work = Work::Watch(Box::new(WatchWork {
                    database,
                    repo,
                    table,
                    events,
                    seconds,
                    initial,
                    incarnations,
                }));
                return Ok(Plan {
                    id,
                    op: "Subscribe",
                    guard: Guard::Read,
                    needs_db: false,
                    work,
                });
            }
            Self::Query {
                database,
                file,
                page_size,
            } => (DataKind::Query, database, file, page_size, false),
            Self::Insert {
                database,
                file,
                yes,
            } => (DataKind::Insert, database, file, None, yes),
            Self::Update {
                database,
                file,
                yes,
            } => (DataKind::Update, database, file, None, yes),
            Self::Delete {
                database,
                file,
                yes,
            } => (DataKind::Delete, database, file, None, yes),
            Self::Upsert {
                database,
                file,
                yes,
            } => (DataKind::Upsert, database, file, None, yes),
            Self::Apply {
                database,
                file,
                yes,
            } => (DataKind::Apply, database, file, None, yes),
        };
        if page_size == Some(0) {
            return Err(ShellError::Usage.into());
        }
        let doc = match file {
            Some(path) => Some(kind.parse(&read_file(&path)?)?),
            None if interactive => return Err(ShellError::DocumentRequired.into()),
            None => None,
        };
        let guard = kind.guard(&database, doc.as_ref(), yes);
        let op = if page_size.is_some() {
            "CreateCursor"
        } else {
            kind.op()
        };
        Ok(Plan {
            id,
            op,
            guard,
            needs_db: false,
            work: Work::Data(Box::new(DataWork {
                kind,
                database,
                page_size,
                doc,
            })),
        })
    }
}

impl DataKind {
    fn op(self) -> &'static str {
        match self {
            Self::Query => "Read",
            Self::Insert => "Insert",
            Self::Update => "Update",
            Self::Delete => "Delete",
            Self::Upsert => "Set",
            Self::Apply => "Execute",
        }
    }

    fn parse(self, bytes: &[u8]) -> Result<BatchDoc, Refusal> {
        let op = match self {
            Self::Query => OpDoc::Query(Box::new(parse(bytes)?)),
            Self::Insert => OpDoc::Insert(Box::new(parse(bytes)?)),
            Self::Update => OpDoc::Update(Box::new(parse(bytes)?)),
            Self::Delete => OpDoc::Delete(Box::new(parse(bytes)?)),
            Self::Upsert => OpDoc::Upsert(Box::new(parse(bytes)?)),
            Self::Apply => return parse(bytes),
        };
        Ok(BatchDoc::single(op))
    }

    fn guard(self, database: &str, doc: Option<&BatchDoc>, yes: bool) -> Guard {
        match (self, doc) {
            (Self::Query, _) => Guard::Read,
            (Self::Insert, _) => Guard::Change { yes },
            (Self::Apply, Some(doc)) if !doc.writes() => Guard::Read,
            (_, Some(doc)) => match doc.loss(database) {
                Some(loss) => Guard::Destroy { yes, loss },
                None => Guard::Change { yes },
            },
            (_, None) => Guard::Destroy {
                yes,
                loss: format!("what the document on standard input names in {database}"),
            },
        }
    }
}

impl DataWork {
    pub(in crate::shell) fn awaits_document(&self) -> bool {
        self.doc.is_none()
    }

    pub(in crate::shell) fn load_document(&mut self, bytes: &[u8]) -> Result<(), Refusal> {
        self.doc = Some(self.kind.parse(bytes)?);
        Ok(())
    }
}
