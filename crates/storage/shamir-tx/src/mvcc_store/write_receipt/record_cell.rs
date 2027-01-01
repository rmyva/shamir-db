//! The per-key in-memory coordination state.

/// Per-key in-memory coordination state — the "record cell".
/// The durable data lives in the single `history` version-log; the cell
/// is rebuildable from the log and held in memory for fast coordination.
#[derive(Debug, Clone, Copy)]
pub(crate) struct RecordCell {
    /// The latest version assigned to this key. Set on every write path
    /// before the physical store mutation. Read by get_at / current_version /
    /// version_of / live_version.
    pub(crate) version: u64,
    /// A10 vacuum anchor deferral: the version of the immediately-PRIOR
    /// write that the L6 fast-path vacuum has DEFERRED deletion for.
    /// `0` = nothing deferred. The fast path does NOT delete `old_v` in the
    /// same call that created it — instead it stores `old_v` here and only
    /// physically deletes the PREVIOUSLY-deferred version (if any) on the
    /// NEXT vacuum_key call. This one-generation slack means the
    /// immediately-prior version is ALWAYS present in history for at
    /// least one more write cycle, closing the TOCTOU race: a reader that
    /// "just missed" registering in `active_snapshots` before vacuum ran
    /// will still find its version in the log.
    pub(crate) vacuum_anchor: u64,
    /// Its `txn_id` identifies a writer that has claimed this cell as the
    /// serialization point for a write-write conflict. Competing reservations
    /// fail, while reads continue to use `version` only; this marker is not a
    /// visibility boundary.
    pub(crate) reserved_by: u64,
    /// Whether `version` removed the record, as far as this process wrote it.
    pub(crate) removed: bool,
    /// A version below `version` arrived after it, so what the cell held before
    /// `version` is not known to be the newest one below it.
    pub(crate) overtook: bool,
}
