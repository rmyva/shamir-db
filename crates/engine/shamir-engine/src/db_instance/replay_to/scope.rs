//! In-memory route validation for staged WAL, before any store is opened.

use shamir_collections::{TFxMap, TFxSet};
use shamir_types::types::record_id::RecordId;
use shamir_wal::{WalEntryV2, WalOpV2};

use crate::table::{table_store_names, table_token_for, TableConfig};
use crate::tx::recovery::is_supported_posting_key;

/// Authoritative table configurations for one staged repository, supplied by
/// the caller from the same catalogue as normal boot. Keep each physical
/// `store_id` unchanged; `None` is the legacy name-based mapping.
///
/// `TableConfig` does not carry persisted index identity. Validate that
/// identity after opening the table, before relying on it for replay.
#[derive(Debug)]
pub struct ReplayScope {
    configs: Vec<TableConfig>,
    dropped: Vec<DroppedTable>,
}

/// A table dropped, or renamed away, whose journal entries may remain.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DroppedTable {
    pub name: String,
    /// Its incarnation; `None` for a table without a store id.
    pub store_id: Option<RecordId>,
    /// Highest version it may have written under `name`.
    pub upto: u64,
}

impl DroppedTable {
    /// Whether `entry` holds an operation this record is about.
    pub fn is_journaled_in(&self, entry: &WalEntryV2) -> bool {
        let token = table_token_for(&self.name);
        let recorded = entry.ops.iter().find_map(|op| match op {
            WalOpV2::TableIncarnation {
                table_id_interned,
                incarnation,
            } if *table_id_interned == token => Some(*incarnation),
            _ => None,
        });
        entry.ops.iter().any(|op| op.table_token() == Some(token))
            && match recorded {
                Some(id) => Some(id) == self.store_id,
                None => entry.commit_version <= self.upto,
            }
    }
}

/// The highest version, per name token, written by a table no longer held under
/// that name. A record whose table `configs` still holds says nothing: that
/// drop or rename did not happen.
pub(crate) fn retired_names(configs: &[TableConfig], dropped: &[DroppedTable]) -> TFxMap<u64, u64> {
    let mut bounds: TFxMap<u64, u64> = TFxMap::default();
    for table in dropped.iter().filter(|table| !held(configs, table)) {
        let bound = bounds.entry(table_token_for(&table.name)).or_default();
        *bound = table.upto.max(*bound);
    }
    bounds
}

fn held(configs: &[TableConfig], dropped: &DroppedTable) -> bool {
    configs
        .iter()
        .any(|config| config.name == dropped.name && config.store_id == dropped.store_id)
}

/// A replay route could not be established without opening a store.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ReplayScopeError {
    #[error("table {table:?} maps to invalid store name {store:?}: expected 1..=255 UTF-8 bytes")]
    InvalidStoreName { table: String, store: String },
    #[error("table {table:?} maps to a store already in replay scope: {store:?}")]
    DuplicateStore { table: String, store: String },
    #[error("table {table:?} hashes to reserved table token zero")]
    ReservedTableToken { table: String },
    #[error("tables {first:?} and {second:?} share replay token {token}")]
    DuplicateTableToken {
        token: u64,
        first: String,
        second: String,
    },
    #[error("WAL transaction {txn_id} requires a nonempty table scope")]
    EmptyTableScope { txn_id: u64 },
    #[error("WAL transaction {txn_id} has no replay route for table token {token}")]
    MissingTableRoute { txn_id: u64, token: u64 },
    #[error("WAL transaction {txn_id} has no provable index route for table token {token}, idx_id {idx_id}")]
    MissingIndexRoute {
        txn_id: u64,
        token: u64,
        idx_id: u32,
    },
}

impl ReplayScope {
    /// Carry the caller's normal-boot catalogue configurations without changing them.
    pub fn new(configs: Vec<TableConfig>) -> Self {
        Self {
            configs,
            dropped: Vec::new(),
        }
    }

    /// Tables the catalogue records as dropped: their operations are not replayed.
    pub fn with_dropped(mut self, dropped: Vec<DroppedTable>) -> Self {
        self.dropped = dropped;
        self
    }

    /// Remove what dropped and renamed-away tables left in the journal: it has
    /// no route, and a table created again under the name must not receive it.
    ///
    /// An entry that records the incarnation is judged by it, whatever its
    /// version; one that records none, by the version bound. A record whose
    /// table the catalogue still holds says nothing: that drop or rename did
    /// not happen. Anything unrecorded stays, so any other loss still refuses.
    pub(super) fn discard_dropped(&self, entries: &mut [WalEntryV2]) {
        let bounds = retired_names(&self.configs, &self.dropped);
        if bounds.is_empty() {
            return;
        }
        let retired: TFxSet<(u64, RecordId)> = self
            .dropped
            .iter()
            .filter(|table| !held(&self.configs, table))
            .filter_map(|table| Some((table_token_for(&table.name), table.store_id?)))
            .collect();
        for entry in entries {
            let version = entry.commit_version;
            let recorded: TFxMap<u64, RecordId> = entry
                .ops
                .iter()
                .filter_map(|op| match op {
                    WalOpV2::TableIncarnation {
                        table_id_interned,
                        incarnation,
                    } => Some((*table_id_interned, *incarnation)),
                    _ => None,
                })
                .collect();
            entry.ops.retain(|op| {
                let Some(token) = op.table_token() else {
                    return true;
                };
                match recorded.get(&token) {
                    Some(id) => !retired.contains(&(token, *id)),
                    None => bounds.get(&token).is_none_or(|&upto| version > upto),
                }
            });
        }
    }

    /// Validate the catalogue routes and every staged operation without I/O.
    /// Staging separately validates the entry-level repo interner scope marker.
    pub(super) fn validate(&self, entries: &[WalEntryV2]) -> Result<(), ReplayScopeError> {
        let mut tables = TFxMap::default();
        let mut stores = TFxSet::default();
        for config in &self.configs {
            let token = table_token_for(&config.name);
            if token == 0 {
                return Err(ReplayScopeError::ReservedTableToken {
                    table: config.name.clone(),
                });
            }
            if let Some(first) = tables.insert(token, config.name.as_str()) {
                return Err(ReplayScopeError::DuplicateTableToken {
                    token,
                    first: first.to_owned(),
                    second: config.name.clone(),
                });
            }

            let names = table_store_names(&config.name, config.store_id.as_ref());
            for store in [names.data, names.info, names.history] {
                // Same UTF-8 byte limit as FjallRepo, including legacy names.
                if store.is_empty() || store.len() > usize::from(u8::MAX) {
                    return Err(ReplayScopeError::InvalidStoreName {
                        table: config.name.clone(),
                        store,
                    });
                }
                if !stores.insert(store.clone()) {
                    return Err(ReplayScopeError::DuplicateStore {
                        table: config.name.clone(),
                        store,
                    });
                }
            }
        }

        for entry in entries {
            for op in &entry.ops {
                validate_op(&tables, entry.txn_id, op)?;
            }
        }
        Ok(())
    }

    /// Hand off the original configs after scope validation, for offline open.
    pub(super) fn into_configs(self) -> Vec<TableConfig> {
        self.configs
    }
}

fn validate_op(
    tables: &TFxMap<u64, &str>,
    txn_id: u64,
    op: &WalOpV2,
) -> Result<(), ReplayScopeError> {
    // Validate the counter's table even though cold recovery skips the delta.
    let (token, broadcast) = match *op {
        WalOpV2::Put {
            table_id_interned, ..
        }
        | WalOpV2::Delete {
            table_id_interned, ..
        }
        | WalOpV2::CounterDelta {
            table_id_interned, ..
        } => (table_id_interned, false),
        WalOpV2::IndexPut {
            table_id_interned,
            idx_id,
            ref key,
            ..
        }
        | WalOpV2::IndexDel {
            table_id_interned,
            idx_id,
            ref key,
            ..
        } => {
            let broadcast = table_id_interned == 0;
            if broadcast && tables.is_empty() {
                return Err(ReplayScopeError::EmptyTableScope { txn_id });
            }
            // WalOpV2 reserves idx_id at zero; the literal key goes to info_store.
            // Preflight checks only the key layout. Table open loads the definitions
            // needed to prove membership in a particular index.
            if idx_id != 0 || !is_supported_posting_key(key) {
                return Err(ReplayScopeError::MissingIndexRoute {
                    txn_id,
                    token: table_id_interned,
                    idx_id,
                });
            }
            (table_id_interned, broadcast)
        }
        WalOpV2::InternerOverlayMerge { .. } | WalOpV2::TableIncarnation { .. } => return Ok(()),
    };
    if tables.is_empty() {
        return Err(ReplayScopeError::EmptyTableScope { txn_id });
    }
    if !broadcast && !tables.contains_key(&token) {
        return Err(ReplayScopeError::MissingTableRoute { txn_id, token });
    }
    Ok(())
}
