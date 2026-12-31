//! [`mapping`] — test-only source-u64 → typed-DTO constructors for the
//! `changes_since` family (task #2072 / step 7 evidence lane).
//!
//! This module is `#[cfg(test)]`-gated in the family manifest and its items
//! are `pub(super)`: they are reachable ONLY from this family's test
//! descendants and are not part of the crate's public API.
//!
//! The live reply in `admin_retention.rs` (`handle_changes_since`) still
//! projects every position through the lossy `u64 as i64` cast
//! (`gap_at`/`changes_since`/`visible_through`) and round-trips the events
//! via `to_qv`. These constructors are the DELIBERATELY UNUSED alternative:
//! they fill the typed shape directly from the source `u64` values, with no
//! `i64` projection anywhere, so positions above `i64::MAX` survive exactly.
//! The family tests pin (a) values above `i64::MAX`, including `u64::MAX`,
//! and (b) a named control proving that for the exercised in-range sample,
//! the mapping produces BYTE-IDENTICAL reply bytes to the legacy reply —
//! i.e. switching the live path to this mapping would not change
//! today's wire for that in-range payload. The live emission is NOT switched in
//! this lane.

use shamir_types::access::Actor;

use super::event::ChangesSinceEvent;
use super::record_change::{ChangeOpKind, ChangesSinceRecordChange};
use super::response::ChangesSinceResponse;

/// Build one record-level change straight from the journal source values:
/// raw key bytes (wire: MessagePack BIN) and the optional value slice
/// (wire: array of byte integers, mirroring the server's
/// `serde_opt_bytes_compat`). No projection, no copy through `i64`.
pub(super) fn record_change_from_source(
    table: &str,
    key: &[u8],
    op: ChangeOpKind,
    value: Option<&[u8]>,
) -> ChangesSinceRecordChange {
    ChangesSinceRecordChange {
        table: table.to_string(),
        key: key.to_vec(),
        op,
        value: value.map(|v| v.to_vec()),
        incarnation: None,
    }
}

/// Build one journal event straight from the source `u64` positions
/// (`commit_version`, `tx_id`, `timestamp_ns`) and the source [`Actor`].
/// Mirrors `shamir_tx::changefeed::ChangelogEvent` field for field without
/// depending on `shamir-tx`.
pub(super) fn event_from_source(
    repo: &str,
    commit_version: u64,
    tx_id: u64,
    actor: Actor,
    timestamp_ns: u64,
    changes: Vec<ChangesSinceRecordChange>,
) -> ChangesSinceEvent {
    ChangesSinceEvent {
        repo: repo.to_string(),
        commit_version,
        tx_id,
        actor,
        timestamp_ns,
        changes,
    }
}

/// Build the typed `changes_since` response straight from the source `u64`
/// cursor, the journal events, the CF-1 `gap_at` marker and the VIS-4c
/// sampled settled prefix — all preserved exactly, including values above
/// `i64::MAX` (where the legacy `as i64` projection corrupts).
pub(super) fn response_from_source(
    changes_since: u64,
    events: Vec<ChangesSinceEvent>,
    gap_at: Option<u64>,
    visible_through: Option<u64>,
) -> ChangesSinceResponse {
    ChangesSinceResponse {
        changes_since,
        events,
        gap_at,
        visible_through,
        lineage_id: None,
        history_epoch: None,
    }
}
