//! [`ShapeStatsPage`] — the `ListShapeStats` response page (R4b step 4).

use crate::admin::{ShapeStatsRow, ShapeStatsTotals};
use serde::{Deserialize, Serialize};

/// One bounded page of per-shape statistics for one repository.
///
/// The page is **best-effort**: under concurrent insert pressure the same
/// execution can be counted both in a listed row and in `other` (which holds
/// aggregate counters, not shape keys), or in neither (the accounting
/// equality is quiescent only). There is no continuation — the registry is
/// capped at 256 rows.
///
/// Deterministic order: `total_nanos` desc, then `executions` desc, then
/// `shape_hex` asc.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShapeStatsPage {
    /// Rendered rows (at most the caller's clamped `limit`).
    pub rows: Vec<ShapeStatsRow>,
    /// The `(other)` fold totals: rows evicted at the cap and executions
    /// that could not reserve a row.
    pub other: ShapeStatsTotals,
    /// Registry rows copied into the snapshot, excluding `(other)` and
    /// taken before the caller's page limit is applied — so it can exceed
    /// `rows.len()` when `truncated` is true. Not a live registry count.
    pub tracked: u32,
    /// `true` when the caller's `limit` cut the page.
    ///
    /// It tells the client only that rows were dropped from this listing
    /// because of its own page size. It does *not* certify the page as a
    /// consistent snapshot: a `truncated: false` page is still best-effort
    /// and can double-count or miss an execution recorded concurrently.
    pub truncated: bool,
}
