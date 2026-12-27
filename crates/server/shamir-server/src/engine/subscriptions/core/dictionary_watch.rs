//! The repositories and tables a subscription delivers under. A repository that
//! is dropped, renamed or replaced ends the stream at once. A source table that
//! is dropped or renamed ends it once every source repository has been drained
//! to the version it then holds. Only a superuser is given changes of another
//! table under a source's name, those written before the stream attached.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

use futures_util::stream::FuturesUnordered;
use futures_util::StreamExt;
use shamir_connect::common::push_envelope::PushKind;
use shamir_db::engine::repo::RepoWriteDomain;
use shamir_db::engine::table::InternerReadView;
use shamir_db::ShamirDb;
use shamir_query_types::batch::distinct_repos;
use shamir_query_types::read::ScopeTable;
use shamir_query_types::subscribe::deliver_mode::DeliverMode;
use shamir_query_types::subscribe::source::SubscriptionSource;
use shamir_query_types::subscription_wire::{
    encode_subscription_data, ReactiveError, SubscriptionData,
};
use shamir_query_types::wire::{WireFault, WireFaultCode};
use tokio::sync::watch;

use crate::subscriptions::flow::reactive::live_scope_fence;
use crate::subscriptions::push::encode_outer_frame;

struct Watched {
    name: String,
    domain: Arc<RepoWriteDomain>,
    retired: watch::Receiver<bool>,
    removed_tables: watch::Receiver<()>,
    incarnation: Vec<u8>,
}

impl Watched {
    /// The registry dropped or renamed this instance.
    fn removed(&self) -> bool {
        self.retired.has_changed().unwrap_or(true) && !*self.retired.borrow()
    }
}

/// What a stream does with one journaled change of a source.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Admission {
    Deliver,
    /// Another table's change under the name of one that is gone: the stream is
    /// ending.
    Pass,
    /// A change under the opened table's name that is not known to be its own:
    /// the stream ends here.
    End,
}

/// One source's table as the stream opened on it.
struct OpenedTable {
    repo: String,
    table: String,
    /// The name held a table when the watch opened.
    found: bool,
    incarnation: Option<[u8; 16]>,
    /// The repository's dictionary: what the table wrote stays readable after
    /// the table is gone.
    interner: Option<Arc<InternerReadView>>,
    /// Journal versions through here were written before the stream attached.
    history_through: AtomicU64,
    /// The table's MVCC store, for the persisted purge-through marker
    /// (#2628). Absent for a table that resolved no store at open.
    mvcc: Option<Arc<shamir_tx::MvccStore>>,
}

impl OpenedTable {
    /// Whether the name still holds the table the stream opened on.
    fn is_held(&self, db: &ShamirDb, db_name: &str) -> bool {
        let Some(instance) = db.get_db(db_name).and_then(|db| db.get_repo(&self.repo)) else {
            return false;
        };
        let live = instance
            .core()
            .table_incarnation(&self.table)
            .map(|id| id.0);
        self.found && instance.has_table(&self.table) && live == self.incarnation
    }
}

/// One entry per repository the deliveries read (the sources and the targets
/// of a reactive batch or call) and one per source table.
#[derive(Default)]
pub(crate) struct DictionaryWatch {
    repos: Vec<Watched>,
    /// A declared repository was already gone when the watch opened.
    gone: bool,
    /// Parallel to the subscription's sources.
    tables: Vec<OpenedTable>,
    /// Something of another table was about to be delivered.
    refused: AtomicBool,
}

impl DictionaryWatch {
    /// Open before attaching the changefeed, so no replacement is missed. The
    /// client's declared incarnation wins over the live one.
    pub(crate) async fn open(
        db: &ShamirDb,
        db_name: &str,
        sources: &[SubscriptionSource],
        deliver: &DeliverMode,
        declared: &[ScopeTable],
    ) -> Self {
        let mut names: Vec<String> = sources.iter().map(|s| s.table.repo.clone()).collect();
        match deliver {
            DeliverMode::Batch(sub) => names.extend(distinct_repos(&sub.batch.queries)),
            DeliverMode::Call(call) => names.push(call.repo.clone()),
            DeliverMode::Records | DeliverMode::Keys => {}
        }
        names.sort();
        names.dedup();

        let mut repos = Vec::with_capacity(names.len());
        let mut gone = false;
        for name in names {
            let declared = declared.iter().find(|scope| scope.repo == name);
            let Some(instance) = db.get_db(db_name).and_then(|db| db.get_repo(&name)) else {
                gone |= declared.is_some();
                continue;
            };
            let domain = Arc::clone(instance.write_domain());
            // Both before the tables are read, so no removal falls in between.
            let retired = domain.replacement_watch();
            let removed_tables = domain.table_removal_watch();
            let incarnation = match declared {
                Some(scope) => scope.incarnation.clone(),
                None => match domain.current_dictionary_incarnation() {
                    Some(live) => live.to_vec(),
                    None => match live_scope_fence(db, db_name, &name).await {
                        Some(scope) => scope.incarnation,
                        None => continue,
                    },
                },
            };
            repos.push(Watched {
                name,
                domain,
                retired,
                removed_tables,
                incarnation,
            });
        }
        let mut tables = Vec::with_capacity(sources.len());
        for source in sources {
            let (repo, table) = (&source.table.repo, &source.table.table);
            let instance = db.get_db(db_name).and_then(|db| db.get_repo(repo));
            let found = instance
                .as_ref()
                .is_some_and(|instance| instance.has_table(table));
            let incarnation = instance
                .as_ref()
                .and_then(|instance| instance.core().table_incarnation(table))
                .map(|id| id.0);
            // `get_table_interner_read_view` instantiates the table and so
            // populates `per_table_mvcc`; resolve the store after it.
            let interner = db.get_table_interner_read_view(db_name, repo, table).await;
            let mvcc = instance.as_ref().and_then(|instance| {
                let token = shamir_db::engine::table::table_token_for(table);
                instance
                    .per_table_mvcc()
                    .get_sync(&token)
                    .map(|entry| Arc::clone(&entry))
            });
            tables.push(OpenedTable {
                repo: repo.clone(),
                table: table.clone(),
                found,
                incarnation,
                interner,
                history_through: AtomicU64::new(0),
                mvcc,
            });
        }
        Self {
            repos,
            gone,
            tables,
            refused: AtomicBool::new(false),
        }
    }

    /// The incarnation source `ordinal` was opened on.
    pub(crate) fn opened_table(&self, ordinal: usize) -> Option<[u8; 16]> {
        self.tables.get(ordinal)?.incarnation
    }

    /// The changefeed of `repo` is attached and `floor` is what was written
    /// before: while the names still hold the opened tables, all of it was
    /// written by them or by their predecessors.
    pub(crate) fn attached(&self, db: &ShamirDb, db_name: &str, repo: &str, floor: u64) {
        for table in self.tables.iter().filter(|table| table.repo == repo) {
            if table.is_held(db, db_name) {
                table.history_through.store(floor, Ordering::Release);
            }
        }
    }

    /// The dictionary `repo` had when the watch opened.
    pub(crate) fn interner_of(&self, repo: &str) -> Option<Arc<InternerReadView>> {
        self.tables
            .iter()
            .filter(|table| table.repo == repo)
            .find_map(|table| table.interner.clone())
    }

    /// The persisted purge-through marker (#2628) of source `ordinal`'s
    /// table, read while the name still holds the opened table. `None`
    /// fails closed: the caller must not deliver the event.
    pub(crate) async fn purge_watermark_of(
        &self,
        db: &ShamirDb,
        db_name: &str,
        ordinal: usize,
    ) -> Option<u64> {
        let table = self.tables.get(ordinal)?;
        if !table.is_held(db, db_name) {
            return None;
        }
        table.mvcc.as_ref()?.purge_through().await.ok()
    }

    /// Whether the name of source `ordinal` still holds the table the stream
    /// opened on. Memory only.
    pub(crate) fn holds(&self, db: &ShamirDb, db_name: &str, ordinal: usize) -> bool {
        self.tables
            .get(ordinal)
            .is_some_and(|table| table.is_held(db, db_name))
    }

    /// What to do with a change of source `ordinal` written under `written`, at
    /// journal version `at`. It is the stream's when the opened table wrote it.
    /// The rights to any other table's rows are unknown, so only an
    /// `unrestricted` subscriber gets those written before the stream attached,
    /// or without an incarnation while the name still holds the opened table.
    /// Memory only.
    pub(crate) fn admits_change(
        &self,
        db: &ShamirDb,
        db_name: &str,
        ordinal: usize,
        written: Option<[u8; 16]>,
        at: u64,
        unrestricted: bool,
    ) -> Admission {
        let Some(table) = self.tables.get(ordinal) else {
            return Admission::Pass;
        };
        if written == table.incarnation {
            return Admission::Deliver;
        }
        let held = table.is_held(db, db_name);
        if unrestricted && (held || at <= table.history_through.load(Ordering::Acquire)) {
            return Admission::Deliver;
        }
        if held {
            self.refused.store(true, Ordering::Release);
            return Admission::End;
        }
        Admission::Pass
    }

    /// Whether a source table of `repo` (of any repository for `None`) has left
    /// its name. Memory only.
    pub(crate) fn source_gone(&self, db: &ShamirDb, db_name: &str, repo: Option<&str>) -> bool {
        self.tables
            .iter()
            .filter(|table| repo.is_none_or(|repo| table.repo == repo))
            .any(|table| {
                // No removal since the watch opened: nothing to look up.
                let untouched = table.found
                    && self.repos.iter().any(|watched| {
                        watched.name == table.repo
                            && !watched.removed_tables.has_changed().unwrap_or(true)
                    });
                !untouched && !table.is_held(db, db_name)
            })
    }

    /// cancel-safe: yes — observes only. Resolves once a source table has left
    /// its name.
    pub(crate) async fn wait_source_gone(&self, db: &ShamirDb, db_name: &str) {
        loop {
            // Subscribed before looking, so a removal in between is not missed.
            let mut signals: FuturesUnordered<_> = self
                .repos
                .iter()
                .map(|watched| {
                    let mut removal = watched.domain.table_removal_watch();
                    async move {
                        let _ = removal.changed().await;
                    }
                })
                .collect();
            if self.source_gone(db, db_name, None) {
                return;
            }
            if signals.next().await.is_none() {
                std::future::pending::<()>().await;
            }
        }
    }

    /// Call after reading data and before pushing it. Memory only.
    pub(crate) fn is_replaced(&self) -> bool {
        self.refused.load(Ordering::Acquire) || self.repository_replaced()
    }

    fn repository_replaced(&self) -> bool {
        self.gone
            || self.repos.iter().any(|watched| {
                watched.retired.has_changed().unwrap_or(true)
                    || watched
                        .domain
                        .current_dictionary_incarnation()
                        .is_none_or(|live| live.as_slice() != watched.incarnation.as_slice())
            })
    }

    /// cancel-safe: yes — observes only. Resolves when the registry drops,
    /// renames or replaces a watched repository.
    pub(crate) async fn wait_replaced(&self) {
        let mut signals: FuturesUnordered<_> = self
            .repos
            .iter()
            .map(|watched| {
                let mut retired = watched.retired.clone();
                async move {
                    let _ = retired.changed().await;
                }
            })
            .collect();
        if signals.next().await.is_none() {
            std::future::pending::<()>().await;
        }
    }

    /// The process-unique id of the watched instance of `repo`, which keys the
    /// shared caches.
    pub(crate) fn repo_instance(&self, repo: &str) -> Option<u64> {
        self.repos
            .iter()
            .find(|watched| watched.name == repo)
            .map(|watched| watched.domain.token())
    }

    /// Why the stream has to say it ended: the name of a repository or table
    /// leads nowhere (`unknown_table`), or to another dictionary
    /// (`dictionary_mismatch`). `None` when neither is the case.
    fn end_reason(&self, db: &ShamirDb, db_name: &str) -> Option<WireFaultCode> {
        if self.gone || self.repos.iter().any(Watched::removed) {
            return Some(WireFaultCode::UnknownTable);
        }
        if self.repository_replaced() {
            return Some(WireFaultCode::DictionaryMismatch);
        }
        (self.refused.load(Ordering::Acquire) || self.source_gone(db, db_name, None))
            .then_some(WireFaultCode::UnknownTable)
    }

    /// The last event of such a stream: `Closed` itself carries no data.
    pub(crate) fn reason_frame(
        &self,
        db: &ShamirDb,
        db_name: &str,
        sub_id: u64,
        seq: u64,
    ) -> Option<Vec<u8>> {
        let code = self.end_reason(db, db_name)?;
        let data = encode_subscription_data(&SubscriptionData::ReactiveError(ReactiveError {
            error: WireFault::code(code),
        }))
        .ok()?;
        encode_outer_frame(PushKind::Event, sub_id, seq, Some(&data), None).ok()
    }
}
