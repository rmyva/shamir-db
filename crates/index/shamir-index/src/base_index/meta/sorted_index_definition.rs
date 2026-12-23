//! Definition of a single sorted (B-tree-by-value) index.
//!
//! The physical key layout written by `SortedIndexManager` is:
//!
//! ```text
//!   physical_key  = SORTED_TAG (1 byte)
//!                 ||  name_interned (8 bytes BE)
//!                 ||  encoded_value (variable)
//!                 ||  record_id (16 bytes)
//!   physical_value = empty Bytes  (or a versioned projection envelope
//!                     for covering indexes)
//! ```
//!
//! `SORTED_TAG` is chosen to be distinct from the hash-index tag so
//! the two indexes never collide in the same info_store. Within one
//! `name_interned`, all entries share that prefix, so a prefix scan
//! returns every record matching this index in **value order**.

use crate::base_index::index_definition::PlannedIndex;
use crate::state::IndexState;
use serde::{Deserialize, Serialize};
use shamir_tx::{IndexFamily, Provenance};

/// Distinguishes sorted-index physical keys from any other key kind
/// that lives in the same info_store. Must NOT collide with
/// `IndexRecordKey::TAG` (see index_record_key.rs) or any system
/// RecordId byte pattern. RecordId::system uses a 4-byte zero prefix
/// followed by name bytes — first byte is 0x00. Hash-index keys
/// start with the unique flag (0 or 1). So 0x80 is a safe pick.
pub(crate) use shamir_types::core::sorted_index_layout::SORTED_TAG;

/// Definition of a sorted index — minimal, since we only support
/// single-field for now.
///
/// `PartialEq`/`Eq` are hand-written (NOT derived) so `instance_epoch`
/// (in-memory-only identity, see that field's doc) does not participate in
/// equality — mirrors `IndexDefinition`'s identical hand-written impl and
/// its doc for the full rationale.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SortedIndexDefinition {
    /// Interned id of the index name.
    pub name_interned: u64,
    /// Single field path, expressed as interner keys (matches the
    /// regular `IndexInfoItem::path`).
    pub field_path: Vec<u64>,
    /// Covering index: extra field paths (as raw string segments) whose
    /// values are projected into the index entry's physical_value.
    /// Persisted so the metadata survives restarts.
    #[serde(default)]
    pub included_fields: Vec<Vec<String>>,
    /// Pre-interned form of `included_fields` — transient, not
    /// persisted. Populated at registration time (see
    /// `SortedIndexManager::intern_included_paths`) or rebuilt after
    /// load from disk. Empty means "no covering projection".
    #[serde(skip)]
    pub included_fields_interned: Vec<Vec<u64>>,
    /// F-71 (#898): durable floor for the AsOf cursor-seek gate
    /// (`SortedIndexManager::last_mutation_version`) — the MVCC version up
    /// to which this index's postings are KNOWN to mirror the table's
    /// content, set once at the end of a successful backfill (see
    /// `SortedIndexManager::mark_ready_at`) to the table's
    /// `last_committed_version` at that moment (**never** `0`, even for an
    /// index whose backfill observed no rows — an empty table is still
    /// "ready" as of the current version, not as of the dawn of time).
    ///
    /// Persisted (unlike `included_fields_interned`) so a restart restores
    /// the EXACT epoch instead of falling back to a lower, merely-safe
    /// floor: `SortedIndexManager::load()` seeds the in-memory
    /// `last_mutation_version` high-water from this field for every loaded
    /// definition, closing the F-67 regression where a fresh manager read
    /// every index's epoch as `0` after ANY restart (see that task's
    /// brief). `#[serde(default)]` keeps loading pre-F-71 persisted blobs
    /// backward-compatible: a definition written before this field existed
    /// decodes with `ready_at_version == 0`, the same (safe, if permissive)
    /// default the epoch already had before this fix.
    #[serde(default)]
    pub ready_at_version: u64,
    /// F-72 (#899, P0): planner-visibility lifecycle state, reusing
    /// `shamir_index::state::IndexState` directly (the same type index2's
    /// registry uses — no parallel enum). A freshly-registered definition
    /// starts `Building` (set explicitly by
    /// `TableManager::create_sorted_index_with_include`, mirroring
    /// `IndexDefinition::state`) and is flipped to `Ready` once its backfill
    /// fully completes. `Ready` is the `#[default]`/`#[serde(default)]`
    /// value, so every freshly-constructed definition — and, via
    /// `SortedIndexManager::load`'s decode fallback below, every PRE-`state`
    /// on-disk definition — is `Ready` unless a CREATE explicitly marks it
    /// `Building`.
    ///
    /// Persistence NOTE: `#[serde(default)]` on this field is only the value a
    /// freshly-built definition starts with. A pre-`state` record on disk is
    /// NOT lifted to `Ready` any more: the durable framing
    /// (`crate::durable_family`) identifies this crate's own bytes, and a
    /// `bincode`-era definition blob is refused with a typed error instead of
    /// being reinterpreted.
    #[serde(default)]
    pub state: IndexState,

    /// R0-B (#1008): in-memory-only instance identity, minted fresh on every
    /// CREATE ([`register`](crate::base_index::sorted_index_manager::SortedIndexManager::register))
    /// and bumped on every RENAME
    /// ([`rename_definition`](crate::base_index::sorted_index_manager::SortedIndexManager::rename_definition)).
    /// Mirrors `IndexDefinition::instance_epoch` (base_index regular/unique)
    /// — see that field's doc for the full rationale: this is the tiebreaker
    /// the commit-time reconcile in `shamir-engine::tx::pre_commit` uses to
    /// distinguish a DROP+CREATE-same-name (ABA) or a RENAME from the SAME
    /// live instance a tx staged ops against. `#[serde(skip)]` — mirrors the
    /// existing [`included_fields_interned`](Self::included_fields_interned)
    /// precedent immediately above: never persisted, only needs to survive
    /// within one process's uptime. `default = "next_instance_epoch"` mints
    /// a FRESH value on every deserialize path too (the derive-based
    /// `Deserialize` used by the durable codec), so a definition reloaded from
    /// disk on restart never collides with a stale in-memory epoch from before
    /// the restart.
    #[serde(skip, default = "next_instance_epoch")]
    pub instance_epoch: u64,
}

/// R0-B (#1008): process-wide monotonic counter minting fresh
/// [`SortedIndexDefinition::instance_epoch`] values. See
/// `index_definition.rs`'s identical `NEXT_INSTANCE_EPOCH` for the full
/// rationale (a single global counter per family is enough — `Provenance`
/// only ever compares epochs within the SAME family). A separate counter
/// from base_index's is intentional: sorted and base_index (regular/unique)
/// are different `IndexWriteOp` families (see
/// `shamir_tx::index_write_op::IndexFamily`), so their epoch spaces never
/// need to be comparable to each other.
static NEXT_INSTANCE_EPOCH: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// Mint a fresh, process-wide-unique instance epoch. See
/// [`NEXT_INSTANCE_EPOCH`]'s doc.
pub(crate) fn next_instance_epoch() -> u64 {
    NEXT_INSTANCE_EPOCH.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

impl SortedIndexDefinition {
    pub fn new(name_interned: u64, field_path: Vec<u64>) -> Self {
        Self {
            name_interned,
            field_path,
            included_fields: Vec::new(),
            included_fields_interned: Vec::new(),
            ready_at_version: 0,
            state: IndexState::default(),
            instance_epoch: next_instance_epoch(),
        }
    }

    /// Construct with covering-index included field paths (string form only;
    /// call `SortedIndexManager::intern_included_paths` or use
    /// `with_included_interned` to populate the interned form).
    pub fn with_included(
        name_interned: u64,
        field_path: Vec<u64>,
        included_fields: Vec<Vec<String>>,
    ) -> Self {
        Self {
            name_interned,
            field_path,
            included_fields,
            included_fields_interned: Vec::new(),
            ready_at_version: 0,
            state: IndexState::default(),
            instance_epoch: next_instance_epoch(),
        }
    }

    /// Construct with covering-index included field paths, providing
    /// both the string and pre-interned forms.
    pub fn with_included_interned(
        name_interned: u64,
        field_path: Vec<u64>,
        included_fields: Vec<Vec<String>>,
        included_fields_interned: Vec<Vec<u64>>,
    ) -> Self {
        Self {
            name_interned,
            field_path,
            included_fields,
            included_fields_interned,
            ready_at_version: 0,
            state: IndexState::default(),
            instance_epoch: next_instance_epoch(),
        }
    }

    /// True if this is a covering index (has included fields).
    pub fn is_covering(&self) -> bool {
        !self.included_fields_interned.is_empty()
    }

    pub fn planned(&self) -> PlannedIndex {
        PlannedIndex {
            name_interned: self.name_interned,
            instance_epoch: self.instance_epoch,
        }
    }

    /// R0-B (#1008): build the [`Provenance`] every `IndexWriteOp` planned
    /// against this definition must carry. Mirrors
    /// `IndexDefinition::provenance` (base_index regular/unique) — see that
    /// method's doc.
    pub fn provenance(&self) -> Provenance {
        Provenance {
            family: IndexFamily::Sorted,
            name_interned: self.name_interned,
            instance_epoch: self.instance_epoch,
        }
    }
}

impl PartialEq for SortedIndexDefinition {
    fn eq(&self, other: &Self) -> bool {
        // Deliberately excludes `instance_epoch` — see the struct doc.
        // `included_fields_interned` was already excluded by convention
        // before this field existed (it's a transient rebuild of
        // `included_fields`, not independent content) — preserved here to
        // keep pre-existing equality-based tests/behavior unchanged.
        self.name_interned == other.name_interned
            && self.field_path == other.field_path
            && self.included_fields == other.included_fields
            && self.ready_at_version == other.ready_at_version
            && self.state == other.state
    }
}

impl Eq for SortedIndexDefinition {}
