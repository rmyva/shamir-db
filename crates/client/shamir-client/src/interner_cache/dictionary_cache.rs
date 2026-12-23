//! Dictionary delivery cache (FK1-D §4): per-`(database, repo)` snapshots
//! delivered at authorization.
//!
//! [`DictionaryCache`] mirrors the `RepoDictionarySnapshot` list carried by
//! every `auth_ok` into lock-free per-repo [`FieldMap`]s. A fresh
//! authorization REPLACES each entry wholesale — there is no merge with a
//! stale cache; a new incarnation naturally discards the old map (both
//! directions die with the replaced `Arc<FieldMap>`).

use std::sync::Arc;

use shamir_collections::THasher;
use shamir_connect::common::wire::RepoDictionarySnapshot;

use crate::error::ClientError;
use crate::interner_cache::FieldMap;

/// One delivered snapshot for a single repo: its incarnation plus the
/// name↔id mirror (possibly empty and unpopulated for an incomplete
/// snapshot). Private to this file.
struct RepoEntry {
    incarnation: [u8; 16],
    map: Arc<FieldMap>,
}

/// Build the delivered-dictionary mirror for a recorded dump/refresh: the
/// receipt's entries at completeness watermark `watermark`, populated.
fn snapshot_map(watermark: u64, entries: &[(u64, String)]) -> FieldMap {
    let map = FieldMap::new();
    for (id, name) in entries {
        map.insert_entry(name, *id);
    }
    map.set_complete_epoch(watermark);
    map.set_observed_epoch(watermark);
    map.mark_populated();
    map
}

/// Lock-free registry of dictionaries delivered at authorization, keyed
/// `(database, repo)`.
///
/// `None` lookups mean "no dictionary delivered for this repo" — the caller
/// must bootstrap that repo via op 60 (dump) before lowering.
pub struct DictionaryCache {
    entries: scc::HashMap<(String, String), RepoEntry, THasher>,
}

impl DictionaryCache {
    /// New empty cache.
    pub fn new() -> Self {
        DictionaryCache {
            entries: scc::HashMap::with_hasher(THasher::default()),
        }
    }

    /// Apply the snapshots delivered with one authorization (FK1-D §4).
    ///
    /// Per repo the whole snapshot is applied atomically: the [`FieldMap`]
    /// is built fully before the registry entry is replaced, so a reader
    /// either sees the previous dictionary or the complete new one. A fresh
    /// authorization supersedes any stale cache — replacement is
    /// unconditional, never merged.
    ///
    /// A snapshot with `complete = false` records the incarnation under an
    /// empty, NOT-populated map (the client bootstraps that repo via op 60
    /// later). An empty but complete dictionary (watermark 0, no entries)
    /// is populated-complete. A `complete = false` snapshot carrying
    /// entries is a protocol violation (the wire codec already forbids it
    /// server-side) and is refused with [`ClientError::Protocol`].
    pub fn apply_snapshots(&self, snapshots: &[RepoDictionarySnapshot]) -> Result<(), ClientError> {
        for snapshot in snapshots {
            if !snapshot.complete && !snapshot.entries.is_empty() {
                return Err(ClientError::Protocol(
                    "incomplete dictionary snapshot carries entries".into(),
                ));
            }
            let map = Arc::new(FieldMap::new());
            for (id, name) in &snapshot.entries {
                map.insert_entry(name, *id);
            }
            if snapshot.complete {
                map.set_complete_epoch(snapshot.watermark);
                map.set_observed_epoch(snapshot.watermark);
                map.mark_populated();
            }
            let key = self.key(&snapshot.database, &snapshot.repo);
            let entry = RepoEntry {
                incarnation: snapshot.incarnation,
                map,
            };
            // Unconditional replace (FK1-D §4): a fresh authorization
            // supersedes any stale cache. First delivery inserts; an
            // existing entry is swapped in place under its own key, so a
            // concurrent reader never observes a missing repo — it sees
            // either the previous dictionary or the complete new one.
            if let Err((_occupied_key, entry)) = self.entries.insert_sync(key.clone(), entry) {
                let _ = self
                    .entries
                    .update_sync(&key, move |_, slot: &mut RepoEntry| {
                        *slot = entry;
                    });
            }
        }
        Ok(())
    }

    /// The cached dictionary for `(database, repo)`: the delivered
    /// incarnation plus its name↔id mirror. `None` = no dictionary cached
    /// (the caller must dump via op 60 / touch before lowering).
    pub fn repo_dictionary(&self, database: &str, repo: &str) -> Option<([u8; 16], Arc<FieldMap>)> {
        self.entries.read_sync(&self.key(database, repo), |_, e| {
            (e.incarnation, Arc::clone(&e.map))
        })
    }

    /// The incarnation of the cached dictionary for `(database, repo)`.
    pub fn incarnation_of(&self, database: &str, repo: &str) -> Option<[u8; 16]> {
        self.entries
            .read_sync(&self.key(database, repo), |_, e| e.incarnation)
    }

    /// Every cached dictionary, entries ascending by id, as authorization
    /// delivers it.
    pub fn snapshots(&self) -> Vec<RepoDictionarySnapshot> {
        let mut out = Vec::new();
        self.entries.iter_sync(|(database, repo), entry| {
            let complete = entry.map.is_populated();
            let entries = if complete {
                entry.map.entries()
            } else {
                Vec::new()
            };
            out.push(RepoDictionarySnapshot {
                database: database.clone(),
                repo: repo.clone(),
                incarnation: entry.incarnation,
                watermark: entry.map.complete_epoch(),
                complete,
                entries,
            });
            true
        });
        out
    }

    /// Record a dump/refresh receipt (control op 60, reply record 21
    /// kind 60) for `(database, repo)` under the entry's own atomic step:
    /// `apply` merges the receipt into the legacy [`FieldMap`] (receiving
    /// whether the recorded incarnation changed, so a new Inc discards the
    /// old map first), then the delivered incarnation and its complete
    /// name↔id mirror replace any previous entry wholesale. Running the
    /// legacy merge and the replacement together keeps a concurrent fenced
    /// `merge_touch` from observing a cleared map or populating the
    /// replaced entry (§B.7); on an `apply` error nothing is replaced.
    ///
    /// `watermark` is the receipt's contiguous prefix `W`.
    pub fn record_dump<F>(
        &self,
        database: &str,
        repo: &str,
        incarnation: [u8; 16],
        watermark: u64,
        legacy: &FieldMap,
        apply: F,
    ) -> Result<(), ClientError>
    where
        F: FnOnce(&FieldMap, bool) -> Result<(), ClientError>,
    {
        let key = self.key(database, repo);
        let mut apply = Some(apply);
        let mut error: Option<ClientError> = None;
        let updated = self
            .entries
            .update_sync(&key, |_, slot: &mut RepoEntry| {
                let apply = apply.take().expect("updater runs at most once");
                let incarnation_changed = slot.incarnation != incarnation;
                if let Err(err) = apply(legacy, incarnation_changed) {
                    error = Some(err);
                    return false;
                }
                slot.incarnation = incarnation;
                slot.map = Arc::new(snapshot_map(watermark, &legacy.entries()));
                true
            })
            .unwrap_or(false);
        if let Some(err) = error {
            return Err(err);
        }
        if updated {
            return Ok(());
        }
        // No entry existed (cold dump): apply to the legacy map and insert
        // the fresh snapshot, replacing any racing insert unconditionally.
        let apply = apply.take().expect("absent entry skips the updater");
        apply(legacy, false)?;
        let entry = RepoEntry {
            incarnation,
            map: Arc::new(snapshot_map(watermark, &legacy.entries())),
        };
        if let Err((_occupied_key, entry)) = self.entries.insert_sync(key.clone(), entry) {
            let _ = self
                .entries
                .update_sync(&key, move |_, slot: &mut RepoEntry| {
                    *slot = entry;
                });
        }
        Ok(())
    }

    /// Merge sparse op-61 touch mappings into the cached dictionary for
    /// `(database, repo)` without moving the completeness watermark: the
    /// mirror behind `Client::repo_scope` must see touched names immediately,
    /// or lowering would miss them until the next full dump.
    ///
    /// Fenced on `fence` under the entry's own atomic update: the check,
    /// the mirror merge and the `legacy` [`FieldMap`] merge are one step,
    /// so a concurrent `record_dump`/`apply_snapshots` that replaced the
    /// entry (new incarnation) is never populated by a stale touch reply
    /// (§B.7). Returns `true` only when the fence matched and both maps
    /// were updated; otherwise nothing is applied.
    pub fn merge_touch(
        &self,
        database: &str,
        repo: &str,
        fence: [u8; 16],
        entries: &[(u64, String)],
        observed_high: u64,
        legacy: &FieldMap,
    ) -> bool {
        let key = self.key(database, repo);
        self.entries
            .update_sync(&key, |_, slot: &mut RepoEntry| {
                if slot.incarnation != fence {
                    return false;
                }
                for (id, name) in entries {
                    slot.map.insert_sparse_entry(name, *id);
                }
                slot.map.set_observed_epoch(observed_high);
                for (id, name) in entries {
                    legacy.insert_sparse_entry(name, *id);
                }
                legacy.set_observed_epoch(observed_high);
                true
            })
            .unwrap_or(false)
    }

    /// Forget the dictionary of `(database, repo)`.
    pub(crate) fn forget(&self, database: &str, repo: &str) {
        let _ = self.entries.remove_sync(&self.key(database, repo));
    }

    /// Forget every dictionary of `database`.
    pub(crate) fn forget_database(&self, database: &str) {
        self.entries.retain_sync(|key, _| key.0 != database);
    }

    fn key(&self, database: &str, repo: &str) -> (String, String) {
        (database.to_string(), repo.to_string())
    }
}

impl Default for DictionaryCache {
    fn default() -> Self {
        DictionaryCache::new()
    }
}
