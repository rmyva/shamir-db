//! Index configuration and sync status
//!
//! # bincode forward-compat for `IndexDefinition::state` (F-72, #899)
//!
//! bincode 1.3.3 (this workspace's pinned version) is a positional,
//! non-self-describing format: `#[serde(default)]` on a NEW trailing field
//! does NOT rescue a read of OLD on-disk bytes — the read fails with
//! `io error: unexpected end of file`, proven for this exact struct shape by
//! `crates/index/shamir-index/src/tests/index_state_compat_tests.rs` and documented
//! in full in `state.rs`'s module doc. `IndexDefinition` gained a trailing
//! `state: IndexState` field for F-72, so a `BTreeMap<u64, IndexDefinition>`
//! written before that field existed can no longer be decoded as the current
//! shape.
//!
//! [`IndexInfo::decode_bytes`] closes this the same way
//! `persistence::load_index2_metadata` does for index2 metadata: try the
//! current (with-`state`) shape first, and on a decode failure fall back to a
//! pre-`state` shadow shape (`IndexDefinitionNoState`), lifting every legacy
//! definition to `state = Ready` (every pre-`state` persisted index was, by
//! definition, fully built — a `Building` index could never have been
//! persisted before the field existed). The derived `Deserialize` impl below
//! is kept for round-tripping CURRENT-shape data (e.g. serde-generic
//! contexts, tests) but is NOT forward-compat by itself — every load-from-disk
//! call site MUST go through `decode_bytes`, not raw `bincode::deserialize`.

use crate::base_index::index_definition::IndexDefinition;
use crate::base_index::index_info_item::IndexInfoItem;
use crate::base_index::index_status::IndexStatus;
use crate::state::IndexState;
use bincode::Options;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::BTreeMap;
#[cfg(test)]
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;

/// Pre-`state` on-disk shadow shape of `IndexDefinition`, used ONLY by the
/// forward-compat fallback in [`Deserialize for IndexInfo`](struct.IndexInfo.html).
/// Mirrors the exact field order/types `IndexDefinition` had before the
/// `state` field was added, so genuinely old on-disk bytes can be decoded and
/// lifted to the current shape. Write-side always emits the current shape;
/// this is read-only.
#[derive(Debug, Deserialize)]
struct IndexDefinitionNoState {
    pub name_interned: u64,
    pub paths: Vec<IndexInfoItem>,
}

impl From<IndexDefinitionNoState> for IndexDefinition {
    fn from(legacy: IndexDefinitionNoState) -> Self {
        IndexDefinition {
            name_interned: legacy.name_interned,
            paths: legacy.paths,
            // Every pre-`state` persisted index was fully built; a `Building`
            // index could not have been persisted before this field existed.
            state: IndexState::default(),
            // R0-B (#1008): mint a fresh in-memory epoch — this legacy shape
            // predates the field entirely, same reasoning as every other
            // load path (see `IndexDefinition::instance_epoch`'s doc).
            instance_epoch: crate::base_index::index_definition::next_instance_epoch(),
        }
    }
}

/// Wrapper around Arc<AtomicU8> that implements Default for deserialization.
/// The default value is IndexStatus::Actual.
#[derive(Debug, Clone)]
struct StatusAtom(Arc<AtomicU8>);

impl Default for StatusAtom {
    fn default() -> Self {
        Self(Arc::new(AtomicU8::new(IndexStatus::Actual.as_u8())))
    }
}

impl std::ops::Deref for StatusAtom {
    type Target = Arc<AtomicU8>;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

/// Index configuration with list of index definitions and sync status
///
/// # Storage
///
/// Definitions live in a `NodeReplicated<Vec<IndexDefinition>>` — a
/// NUMA-aware, read-mostly RCU-style snapshot. Reads
/// (`iter`/`get_index`/`contains`/`len`) are lock-free against the calling
/// thread's node-local `Arc<Vec<...>>` replica; writes
/// (`add_index`/`remove_index`) copy-on-write and mirror to all node
/// replicas. On single-socket machines (dev, Windows, CI) there is exactly
/// one replica; local reads still perform topology routing. On
/// multi-socket NUMA machines each node reads its own replica without
/// crossing a socket interconnect. Replaces the previous per-node
/// `ArcSwap<Vec<…>>` (post-#292) with per-node replication (NUMA N3 step).
///
/// # Cardinality assumption
///
/// Typical workloads have ≤ ~10 indexes per table, so linear scan over
/// the Vec is cache-friendly and beats `HashMap::get` (~5 ns vs ~30-80 ns)
/// without hashing the key.
///
/// # Serialization
///
/// Status is NOT serialized — runtime-only state. Definitions are
/// converted to/from `BTreeMap<u64, IndexDefinition>` for stable on-disk
/// order (keyed by `name_interned`).
pub struct IndexInfo {
    indexes: shamir_numa::NodeReplicated<Vec<IndexDefinition>>,
    status: StatusAtom,
    #[cfg(test)]
    iter_count: Arc<AtomicUsize>,
}

impl std::fmt::Debug for IndexInfo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let snap = self.indexes.load_local();
        f.debug_struct("IndexInfo")
            .field("indexes", &*snap)
            .field("status", &self.status)
            .finish()
    }
}

impl Serialize for IndexInfo {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        // Convert snapshot to BTreeMap for stable on-disk order.
        // Arc::clone extends the snapshot lifetime beyond the Guard.
        let snap = Arc::clone(&*self.indexes.load_local());
        let map: BTreeMap<u64, IndexDefinition> = snap
            .iter()
            .map(|def| (def.name_interned, def.clone()))
            .collect();
        map.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for IndexInfo {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        // BTreeMap → Vec; on-disk order preserved by BTreeMap's key ordering.
        let map: BTreeMap<u64, IndexDefinition> = BTreeMap::deserialize(deserializer)?;
        let vec: Vec<IndexDefinition> = map.into_values().collect();
        Ok(Self {
            indexes: shamir_numa::NodeReplicated::new(shamir_numa::detect_cached(), vec),
            status: StatusAtom::default(),
            #[cfg(test)]
            iter_count: Arc::new(AtomicUsize::new(0)),
        })
    }
}

impl IndexInfo {
    /// Create empty IndexInfo
    pub fn new() -> Self {
        Self {
            indexes: shamir_numa::NodeReplicated::new(shamir_numa::detect_cached(), Vec::new()),
            status: StatusAtom(Arc::new(AtomicU8::new(IndexStatus::Actual.as_u8()))),
            #[cfg(test)]
            iter_count: Arc::new(AtomicUsize::new(0)),
        }
    }

    /// Create IndexInfo with index definitions from iterator.
    /// Duplicates by `name_interned` resolve last-wins (matches the previous
    /// DashMap-based behavior).
    pub fn from_definitions<I: IntoIterator<Item = IndexDefinition>>(iter: I) -> Self {
        let mut dedup: BTreeMap<u64, IndexDefinition> = BTreeMap::new();
        for def in iter {
            dedup.insert(def.name_interned, def);
        }
        let vec: Vec<IndexDefinition> = dedup.into_values().collect();
        Self {
            indexes: shamir_numa::NodeReplicated::new(shamir_numa::detect_cached(), vec),
            status: StatusAtom(Arc::new(AtomicU8::new(IndexStatus::Actual.as_u8()))),
            #[cfg(test)]
            iter_count: Arc::new(AtomicUsize::new(0)),
        }
    }

    /// Decode a persisted `IndexInfo` blob from raw bincode bytes, with a
    /// forward-compat fallback for blobs written BEFORE `IndexDefinition`
    /// gained its `state` field (F-72, #899).
    ///
    /// Tries the current (with-`state`) shape first via the derived
    /// `Deserialize` impl; on a decode failure falls back to decoding a
    /// `BTreeMap<u64, IndexDefinitionNoState>` (the exact pre-`state` on-disk
    /// shape) and lifts every legacy definition to `state = Ready` — see this
    /// module's doc for why `#[serde(default)]` alone does NOT provide this
    /// rescue for bincode's positional format. Mirrors
    /// `persistence::decode_persisted_indexes`'s pattern for index2 metadata.
    ///
    /// Any OTHER decode failure (the bytes match neither shape — genuine
    /// corruption) is surfaced as an error rather than silently discarding
    /// the caller's existing index definitions.
    pub fn decode_bytes(bytes: &[u8]) -> Result<Self, bincode::Error> {
        match bincode::DefaultOptions::new()
            .with_fixint_encoding()
            .reject_trailing_bytes()
            .deserialize::<IndexInfo>(bytes)
        {
            Ok(info) => Ok(info),
            Err(new_err) => {
                match bincode::DefaultOptions::new()
                    .with_fixint_encoding()
                    .reject_trailing_bytes()
                    .deserialize::<BTreeMap<u64, IndexDefinitionNoState>>(bytes)
                {
                    Ok(legacy_map) => {
                        log::warn!(
                            "IndexInfo: decoded with pre-`state` legacy fallback \
                         ({} definition(s) lifted to state=Ready). New-shape decode error: {}",
                            legacy_map.len(),
                            new_err
                        );
                        let vec: Vec<IndexDefinition> = legacy_map
                            .into_values()
                            .map(IndexDefinition::from)
                            .collect();
                        Ok(Self {
                            indexes: shamir_numa::NodeReplicated::new(
                                shamir_numa::detect_cached(),
                                vec,
                            ),
                            status: StatusAtom(Arc::new(AtomicU8::new(
                                IndexStatus::Actual.as_u8(),
                            ))),
                            #[cfg(test)]
                            iter_count: Arc::new(AtomicUsize::new(0)),
                        })
                    }
                    Err(_legacy_err) => {
                        // Decodes as neither shape — genuine corruption. Surface
                        // the ORIGINAL (current-shape) error, matching the
                        // `unwrap_or_else(|_| IndexInfo::new())` call sites'
                        // existing error-shape expectations.
                        Err(new_err)
                    }
                }
            }
        }
    }

    /// Check if indexing is enabled
    pub fn is_enabled(&self) -> bool {
        !self.indexes.load_local().is_empty()
    }

    /// Get current status
    pub fn status(&self) -> IndexStatus {
        IndexStatus::from_u8(self.status.load(Ordering::Acquire))
    }

    /// Set status
    pub fn set_status(&self, status: IndexStatus) {
        self.status.store(status.as_u8(), Ordering::Release);
    }

    /// Mark as pending (needs sync)
    pub fn mark_pending(&self) {
        self.set_status(IndexStatus::Pending);
    }

    /// Add or update an index definition (copy-on-write under a CAS loop).
    ///
    /// If a definition with the same `name_interned` exists, it is replaced
    /// in-place; otherwise the new definition is appended. Last-write-wins
    /// matches the previous `DashMap::insert` semantics.
    ///
    /// Uses `NodeReplicated::rcu` so concurrent `add_index`/`remove_index`
    /// callers retry their COW pass instead of overwriting each other, and
    /// the winning value is mirrored to all per-node replicas.
    pub fn add_index(&self, index_def: IndexDefinition) {
        self.indexes.rcu(|cur| {
            let mut new_vec: Vec<IndexDefinition> = (*cur).clone();
            match new_vec
                .iter()
                .position(|d| d.name_interned == index_def.name_interned)
            {
                Some(pos) => new_vec[pos] = index_def.clone(),
                None => new_vec.push(index_def.clone()),
            }
            new_vec
        });
        self.mark_pending();
    }

    /// #2205 (same-name direct-create race): atomic conditional state
    /// replacement — flips the definition named `name_interned` to
    /// `new_state` ONLY if its current `instance_epoch` equals
    /// `expected_epoch`. Returns the updated definition on success;
    /// `None` when the name is absent OR held by a definition with a
    /// different epoch (e.g. a concurrent same-name CREATE replaced the
    /// entry mid-build) — in that case nothing is modified.
    ///
    /// `IndexDefinition`'s `PartialEq` deliberately excludes
    /// `instance_epoch`, so equality-based publication cannot distinguish
    /// two same-shape builds; this primitive binds publication to the exact
    /// instance the calling build registered, atomically inside the same
    /// `rcu` CAS pass that performs the flip.
    /// `pub(crate)`: in-crate regular-family CREATE publication only (#2205).
    pub(crate) fn set_state_if_epoch_matches(
        &self,
        name_interned: u64,
        expected_epoch: u64,
        new_state: crate::state::IndexState,
    ) -> Option<IndexDefinition> {
        let flipped = std::cell::Cell::new(None);
        self.indexes.rcu(|cur| {
            flipped.set(None);
            let mut new_vec: Vec<IndexDefinition> = (*cur).clone();
            if let Some(d) = new_vec
                .iter_mut()
                .find(|d| d.name_interned == name_interned)
            {
                if d.instance_epoch == expected_epoch {
                    d.state = new_state;
                    flipped.set(Some(d.clone()));
                    return new_vec;
                }
            }
            (*cur).clone()
        });
        let flipped = flipped.into_inner();
        if flipped.is_some() {
            self.mark_pending();
        }
        flipped
    }

    /// Remove an index by its interned name (copy-on-write under a CAS loop).
    /// Returns true if an index was removed.
    pub fn remove_index(&self, name_interned: u64) -> bool {
        let mut removed = false;
        self.indexes.rcu(|cur| {
            let initial_len = cur.len();
            let new_vec: Vec<IndexDefinition> = cur
                .iter()
                .filter(|d| d.name_interned != name_interned)
                .cloned()
                .collect();
            removed = new_vec.len() != initial_len;
            new_vec
        });
        if removed {
            self.mark_pending();
        }
        removed
    }

    /// Get the number of index definitions
    pub fn len(&self) -> usize {
        self.indexes.load_local().len()
    }

    /// Check if there are no indexes
    pub fn is_empty(&self) -> bool {
        self.indexes.load_local().is_empty()
    }

    /// Get an index definition by interned name
    pub fn get_index(&self, name_interned: u64) -> Option<IndexDefinition> {
        self.indexes
            .load_local()
            .iter()
            .find(|d| d.name_interned == name_interned)
            .cloned()
    }

    /// Iterate over all index definitions.
    ///
    /// Returns an owned iterator over a snapshot of the current registry.
    /// The snapshot Arc is held by the returned iterator so concurrent
    /// writers' COW replacements don't disturb the iteration.
    pub fn iter(&self) -> impl Iterator<Item = IndexDefinition> + '_ {
        #[cfg(test)]
        self.iter_count.fetch_add(1, Ordering::Relaxed);
        // Arc::clone extends the snapshot lifetime past the Guard's scope.
        let snap = Arc::clone(&*self.indexes.load_local());
        let len = snap.len();
        (0..len).map(move |i| snap[i].clone())
    }

    #[cfg(test)]
    pub(crate) fn reset_iter_count(&self) {
        self.iter_count.store(0, Ordering::Relaxed);
    }

    #[cfg(test)]
    pub(crate) fn iter_count(&self) -> usize {
        self.iter_count.load(Ordering::Relaxed)
    }

    /// Borrowed snapshot of the whole definition set: one `Arc` clone, no
    /// per-definition cloning. Singular planners iterate `&defs` from this.
    pub fn snapshot(&self) -> Arc<Vec<IndexDefinition>> {
        Arc::clone(&*self.indexes.load_local())
    }

    /// Check if an index exists
    pub fn contains(&self, name_interned: u64) -> bool {
        self.indexes
            .load_local()
            .iter()
            .any(|d| d.name_interned == name_interned)
    }
}

impl Default for IndexInfo {
    fn default() -> Self {
        Self::new()
    }
}

impl Clone for IndexInfo {
    fn clone(&self) -> Self {
        // NodeReplicated is not Clone (owns per-node resources). Build a fresh
        // instance from the current snapshot: take a Vec clone from the local
        // replica and hand it to a new NodeReplicated. Subsequent writes
        // through either instance COW-replace their own replicas independently.
        let snap = Arc::clone(&*self.indexes.load_local());
        Self {
            indexes: shamir_numa::NodeReplicated::new(
                shamir_numa::detect_cached(),
                (*snap).clone(),
            ),
            status: self.status.clone(),
            #[cfg(test)]
            iter_count: Arc::new(AtomicUsize::new(0)),
        }
    }
}

// PartialEq based on indexes only (status is runtime state).
// Compares as a set keyed by `name_interned`, matching the previous
// DashMap-based semantics where insertion order didn't matter.
impl PartialEq for IndexInfo {
    fn eq(&self, other: &Self) -> bool {
        let a = self.indexes.load_local();
        let b = other.indexes.load_local();
        if a.len() != b.len() {
            return false;
        }
        for def_a in a.iter() {
            match b.iter().find(|d| d.name_interned == def_a.name_interned) {
                Some(d) if d == def_a => continue,
                _ => return false,
            }
        }
        true
    }
}

impl Eq for IndexInfo {}

#[cfg(test)]
#[path = "tests/index_info_tests.rs"]
mod tests;
