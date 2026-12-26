//! Unified `__meta__/*` namespace for engine metadata.
//!
//! Each variant maps to a deterministic `RecordId::system(name)` where
//! `name` is a short (≤12 bytes) ASCII tag. Coexists with existing
//! `system:*` keys — new code uses these, old code untouched.

use shamir_types::types::record_id::RecordId;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MetaKey {
    /// Unified index registry (replaces `system:indexes` +
    /// `system:indexes_unique` in the v2 layout).
    Indexes,
    /// Per-table schema, column info.
    Tables,
    /// WAL checkpoint / LSN state.
    Wal,
    /// Active migration coordinator state.
    Migrations,
    /// Interner state. Currently inline as RecordId::system("internals").
    Internals,
    /// Record counter persisted value. Inline as system("count").
    Count,
    /// Stamp of the stored record counter: the open that may trust it.
    CountEpoch,
    /// Repository-level record that decides whether stored counts are trusted.
    CountSeal,
    /// MemBuffer config persistence. Inline as system("buffer_config").
    BufferConfig,
    /// Per-table history retention, stored in the info-twin.
    Retention,
    /// SortedIndexManager registry. Inline as system("sorted_indexes").
    SortedIndexes,
    /// base_index IndexManager regular-index registry.
    /// Inline as system("indexes").
    BaseIndexIndexes,
    /// base_index IndexManager unique-index registry.
    /// Inline as system("indexes_unique").
    BaseIndexIndexesUnique,

    /// Last committed MVCC version (`u64 BE` body).
    ///
    /// Durable recovery marker. Read on repo open to seed
    /// `RepoTxGate::last_committed_version`. Written on every tx
    /// commit during phase 6 (publish). Without this marker, recovery
    /// can't tell which versions in `MvccStore::history` are visible.
    LastCommittedVersion,

    /// Periodic snapshot of next tx id (`u64 BE` body).
    ///
    /// Written every N commits (config, default 100). On recovery, the
    /// engine seeds the counter from `max(this, max(WAL active txn_id))`
    /// so issued tx ids never collide with already-committed ones.
    NextTxId,

    /// Per-table validator bindings (`PersistedValidators`).
    /// Stored in the info-twin alongside `Indexes`.
    Validators,

    RepoIdentity,

    /// Completed-reseed speculative-serve lifecycle certificate
    /// ([`crate::meta::repo_identity`], versioned envelope body).
    /// `Armed` before the first speculative replication page is served;
    /// `Clean` only after a clean shutdown certifies journal + allocation
    /// + data + WAL durability. An `Armed` record at open costs a
    ///   history-epoch bump (followers re-seed).
    LifecycleRecord,

    /// Durable per-(db,repo) follower replication bookmark (`u64 BE` body).
    ///
    /// The highest LEADER `commit_version` applied on this follower repo.
    /// Stored in the per-repo `__tx__` info-store via the same envelope
    /// mechanism as `LastCommittedVersion` / `NextTxId`.
    /// [`crate::meta::repl_bookmark`] reads/writes it; receipt checkpointing
    /// advances it and the receipt pipeline consults it for O(1) idempotent
    /// re-delivery gating.
    ReplicationBookmark,

    /// S5c-X PR6b-1: outstanding replication redo receipt; separate key
    /// from the bookmark; codec only — no production writer in this PR.
    ReplicationReceipt,

    /// The source incarnation each replica table follows.
    ReplicationSources,

    /// The replica tables that follow their source table on trust.
    ReplicationTrust,

    /// Highest version whose index undo records need no WAL frame
    /// ([`crate::index_undo`]).
    IndexUndoFloor,

    /// Highest version whose rows are in history and in every index; an open
    /// repairs only the WAL frames above it.
    IndexRepairedThrough,

    /// Per table (info store): indexes that lack rows and must be rebuilt.
    IndexNeedsRefresh,
}

impl MetaKey {
    /// Short ASCII tag stored after the 4-byte zero system-prefix.
    /// Max 12 bytes per `RecordId::system`.
    pub const fn tag(self) -> &'static str {
        match self {
            MetaKey::Indexes => "_m.idx",
            MetaKey::Tables => "_m.tbl",
            MetaKey::Wal => "_m.wal",
            MetaKey::Migrations => "_m.mig",
            MetaKey::Internals => "internals",
            MetaKey::Count => "count",
            MetaKey::CountEpoch => "count_epoch",
            MetaKey::CountSeal => "_t.cseal",
            MetaKey::BufferConfig => "buffer_config",
            MetaKey::Retention => "_m.ret",
            MetaKey::SortedIndexes => "sorted_indexes",
            MetaKey::BaseIndexIndexes => "indexes",
            MetaKey::BaseIndexIndexesUnique => "indexes_unique",
            MetaKey::LastCommittedVersion => "_t.lcv",
            MetaKey::NextTxId => "_t.nti",
            MetaKey::Validators => "_m.val",
            MetaKey::RepoIdentity => "_t.rid",
            MetaKey::LifecycleRecord => "_t.lcr",
            MetaKey::ReplicationBookmark => "_t.rbm",
            MetaKey::ReplicationReceipt => "_t.rrc",
            MetaKey::ReplicationSources => "_t.rsr",
            MetaKey::ReplicationTrust => "_t.rtr",
            MetaKey::IndexUndoFloor => "_t.iuf",
            MetaKey::IndexRepairedThrough => "_t.irt",
            MetaKey::IndexNeedsRefresh => "_t.inr",
        }
    }

    pub fn as_record_id(self) -> RecordId {
        RecordId::system(self.tag())
    }
}
