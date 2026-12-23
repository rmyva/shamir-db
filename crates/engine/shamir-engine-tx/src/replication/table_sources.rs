//! Which source table each replica table follows, and which replica tables
//! follow theirs on trust: they held rows before anything was recorded, so the
//! source may have replaced the table those rows came from.

use std::sync::Arc;

use serde::de::DeserializeOwned;
use serde::Serialize;
use shamir_collections::TFxMap;
use shamir_storage::error::{DbError, DbResult};
use shamir_storage::types::{RecordKey, Store};

use crate::meta::{MetaEnvelope, MetaKey};
use crate::tx::commit::core::RepoCore;

/// `(table, source incarnation, replica incarnation it was taken into)`.
type Row = (String, [u8; 16], Option<[u8; 16]>);

/// `(table, replica incarnation that holds the rows taken on trust)`.
type TrustRow = (String, Option<[u8; 16]>);

pub(super) struct TableSources {
    by_table: TFxMap<String, ([u8; 16], Option<[u8; 16]>)>,
    on_trust: TFxMap<String, Option<[u8; 16]>>,
    changed: bool,
}

impl TableSources {
    pub(super) async fn load(store: &Arc<dyn Store>) -> DbResult<Self> {
        let rows: Vec<Row> = load_rows(store, MetaKey::ReplicationSources).await?;
        let trusted: Vec<TrustRow> = load_rows(store, MetaKey::ReplicationTrust).await?;
        Ok(Self {
            by_table: rows
                .into_iter()
                .map(|(table, source, replica)| (table, (source, replica)))
                .collect(),
            on_trust: trusted.into_iter().collect(),
            changed: false,
        })
    }

    /// Whether something is recorded about the replica table of this
    /// incarnation.
    pub(super) fn records(&self, table: &str, replica: Option<[u8; 16]>) -> bool {
        self.by_table
            .get(table)
            .is_some_and(|(_, into)| *into == replica)
    }

    /// Notes that the replica table held rows when its source was first
    /// recorded. Re-creating the table ends it.
    pub(super) fn take_on_trust(&mut self, table: &str, replica: Option<[u8; 16]>) {
        self.on_trust.insert(table.to_owned(), replica);
        self.changed = true;
    }

    /// Takes one event's source incarnations. `Err(table)`: the source table
    /// behind `table` changed while ours did not, and nothing was taken. A
    /// table of ours that was re-created follows whatever arrives next.
    pub(super) fn take(
        &mut self,
        event: &[(String, [u8; 16])],
        replica: impl Fn(&str) -> Option<[u8; 16]>,
    ) -> Result<(), String> {
        for (table, source) in event {
            if let Some((taken, into)) = self.by_table.get(table) {
                if taken != source && *into == replica(table) {
                    return Err(table.clone());
                }
            }
        }
        for (table, source) in event {
            self.bind(table, *source, replica(table));
        }
        Ok(())
    }

    fn bind(&mut self, table: &str, source: [u8; 16], replica: Option<[u8; 16]>) {
        let binding = (source, replica);
        if self.by_table.get(table) != Some(&binding) {
            self.by_table.insert(table.to_owned(), binding);
            self.changed = true;
        }
    }

    pub(super) async fn save(&self, store: &Arc<dyn Store>) -> DbResult<()> {
        if !self.changed {
            return Ok(());
        }
        let mut rows: Vec<Row> = self
            .by_table
            .iter()
            .map(|(table, (source, replica))| (table.clone(), *source, *replica))
            .collect();
        rows.sort_unstable();
        let mut trusted: Vec<TrustRow> = self
            .on_trust
            .iter()
            .map(|(table, replica)| (table.clone(), *replica))
            .collect();
        trusted.sort_unstable();
        // Trust first: a record without it would read as proven.
        if !trusted.is_empty() {
            save_rows(store, MetaKey::ReplicationTrust, trusted).await?;
        }
        save_rows(store, MetaKey::ReplicationSources, rows).await?;
        store.flush().await
    }
}

/// Records, in a seed image before it is published, the source tables its
/// rows were copied from: each replica table follows that one.
pub async fn record_seeded_sources(
    info: &Arc<dyn Store>,
    sources: &[(String, [u8; 16])],
    replica: impl Fn(&str) -> Option<[u8; 16]>,
) -> DbResult<()> {
    let mut followed = TableSources::load(info).await?;
    for (table, source) in sources {
        followed.bind(table, *source, replica(table));
    }
    followed.save(info).await
}

/// Records, for the replica tables nothing is recorded about, the source
/// table each follows. The caller knows the replica holds nothing older than
/// those source tables.
pub async fn follow_source_tables(repo: &RepoCore, sources: &[(String, [u8; 16])]) -> DbResult<()> {
    // The same admissions as an apply.
    let _admission_lease = repo.commit_admission().try_acquire().map_err(|_| {
        DbError::Conflict("commit admission closed; follower record refused".to_string())
    })?;
    let permit = repo
        .write_domain()
        .admit()
        .await
        .map_err(|error| DbError::Internal(error.to_string()))?;
    let info = repo.tx_info_store().await?;
    // Counted before the marker lock: opening a table is not done under it.
    let mut holding = Vec::new();
    let recorded = TableSources::load(&info).await?;
    for (table, _) in sources {
        let replica = repo.table_incarnation(table).map(|id| id.0);
        if repo.has_table(table) && !recorded.records(table, replica) {
            let opened = repo.get_table_admitted(table, &permit).await?;
            if opened.count().await? > 0 {
                holding.push(table.as_str());
            }
        }
    }
    let _marker = repo.marker_write_mutex().lock().await;
    let mut followed = TableSources::load(&info).await?;
    for (table, source) in sources {
        if !repo.has_table(table) {
            continue;
        }
        let replica = repo.table_incarnation(table).map(|id| id.0);
        if !followed.records(table, replica) {
            if holding.contains(&table.as_str()) {
                followed.take_on_trust(table, replica);
            }
            followed.bind(table, *source, replica);
        }
    }
    followed.save(&info).await
}

/// The replica tables that follow their source table on trust, until they are
/// re-created (or the replica is seeded anew).
pub async fn trusted_tables(repo: &RepoCore) -> DbResult<Vec<String>> {
    let info = repo.tx_info_store().await?;
    let followed = TableSources::load(&info).await?;
    let mut names: Vec<String> = followed
        .on_trust
        .into_iter()
        .filter(|(table, replica)| {
            repo.has_table(table) && repo.table_incarnation(table).map(|id| id.0) == *replica
        })
        .map(|(table, _)| table)
        .collect();
    names.sort_unstable();
    Ok(names)
}

/// The replica tables that hold rows while nothing records which source table
/// they follow: whether the source replaced one before now cannot be told.
pub async fn unrecorded_tables(repo: &RepoCore) -> DbResult<Vec<String>> {
    let info = repo.tx_info_store().await?;
    let followed = TableSources::load(&info).await?;
    let mut names = repo.list_table_names();
    names.retain(|table| !followed.by_table.contains_key(table));
    names.sort_unstable();
    let mut holding = Vec::with_capacity(names.len());
    for table in names {
        if repo.get_table_unfenced(&table).await?.count().await? > 0 {
            holding.push(table);
        }
    }
    Ok(holding)
}

async fn load_rows<T: Serialize + DeserializeOwned>(
    store: &Arc<dyn Store>,
    key: MetaKey,
) -> DbResult<Vec<T>> {
    match store.get(record_key(key)).await {
        Ok(bytes) => MetaEnvelope::open_exact(&bytes)
            .map_err(|error| DbError::Codec(format!("replication table sources: {error}"))),
        Err(DbError::NotFound(_)) => Ok(Vec::new()),
        Err(error) => Err(error),
    }
}

async fn save_rows<T: Serialize + DeserializeOwned>(
    store: &Arc<dyn Store>,
    key: MetaKey,
    rows: Vec<T>,
) -> DbResult<()> {
    let bytes = MetaEnvelope::new(rows)
        .encode()
        .map_err(|error| DbError::Codec(format!("replication table sources: {error}")))?;
    store.set(record_key(key), bytes.into()).await?;
    Ok(())
}

fn record_key(key: MetaKey) -> RecordKey {
    RecordKey::from_slice(key.as_record_id().as_bytes())
}
