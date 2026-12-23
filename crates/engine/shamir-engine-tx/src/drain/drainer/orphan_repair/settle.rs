use super::repair::{repair_event, Outcome};
use crate::table::TableManager;
use crate::tx::commit::core::RepoCore;
use crate::tx::drainer::{Drainer, WalEntryV2};
use shamir_collections::TFxMap;
use shamir_storage::error::DbResult;
use shamir_wal::WalOpV2;

/// Data and count of an orphan land apart, so no count taken meanwhile is
/// exact: the tables it changed are counted again on next use.
pub(in crate::tx::drain::drainer) async fn invalidate_counts(
    tables: &TFxMap<u64, TableManager>,
    entry: &WalEntryV2,
) {
    for op in &entry.ops {
        let WalOpV2::CounterDelta {
            table_id_interned, ..
        } = op
        else {
            continue;
        };
        if let Some(table) = tables.get(table_id_interned) {
            if let Err(e) = table.counter().invalidate().await {
                log::warn!("orphan {}: counter: {e}", entry.commit_version);
            }
        }
    }
}

pub(in crate::tx::drain::drainer) async fn settle_event(
    drainer: &Drainer,
    repo: &RepoCore,
    entry: &WalEntryV2,
    orphan_failed: &mut bool,
) -> DbResult<bool> {
    let version = entry.commit_version;
    let outcome = match repair_event(repo, entry).await {
        Ok(outcome) => outcome,
        Err(error) => {
            drainer.record_orphan_failure(orphan_failed, &error);
            log::warn!(
                "drain_step: orphan {version} event repair failed: {error}; leaving pending"
            );
            return Ok(false);
        }
    };
    match outcome {
        Outcome::Repaired => drainer.orphan_repair_metrics.repaired(),
        Outcome::EnqueuePending => {
            // Deferred by a full journal channel: the repair-pending drain
            // lands the event; the orphan itself stays unresolved so a later
            // pass retries it. No failure counters, no gap.
            log::debug!(
                "drain_step: orphan {version} journal channel full; event deferred to \
                 repair-pending; leaving orphan unresolved"
            );
            return Ok(false);
        }
        Outcome::Gap(reason) => {
            if let Err(error) = repo.mark_changefeed_gap(version).await {
                drainer.record_orphan_failure(orphan_failed, &error);
                return Err(error);
            }
            log::warn!("drain_step: orphan {version} remains a GAP: {reason}");
            drainer.orphan_repair_metrics.gap();
        }
    }
    Ok(true)
}
