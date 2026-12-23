//! Whether a live subscription may still read what it delivers. Checked at
//! activation and again before a delivery once the catalogue has moved, so a
//! chmod, chown, chgrp or membership change ends the subscriptions it shuts
//! out and no others.
//!
//! A table that left its name has no record to check: an absent one reads as
//! open, and the last one read may predate a revocation. Nothing more of such a
//! table is delivered, except to a superuser.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

use shamir_db::access::{Action, Actor, ResourcePath};
use shamir_db::ShamirDb;
use shamir_query_types::subscribe::source::SubscriptionSource;
use shamir_tx::RepoTxGate;

use super::dictionary_watch::DictionaryWatch;

/// Read rights of one subscription. An unchanged catalogue costs two atomic
/// loads per delivery; no other subscription or session is looked at.
pub(crate) struct SourceRights<'a> {
    db: &'a ShamirDb,
    db_name: &'a str,
    actor: &'a Actor,
    sources: &'a [SubscriptionSource],
    /// `None`: the positions are unreadable, so every delivery re-checks.
    catalogue: Option<Arc<RepoTxGate>>,
    /// Catalogue positions the rights are known to hold at.
    held_at: [AtomicU64; 2],
    /// Parallel to `sources`: the table left its name, nothing more of it goes
    /// to this subscriber.
    withheld: Vec<AtomicBool>,
}

impl<'a> SourceRights<'a> {
    /// Takes the catalogue positions: authorize the sources after this, so
    /// that a change made meanwhile is seen at the next delivery.
    pub(crate) async fn new(
        db: &'a ShamirDb,
        db_name: &'a str,
        actor: &'a Actor,
        sources: &'a [SubscriptionSource],
    ) -> Self {
        let catalogue = db.catalogue_gate().await;
        let [published, settled] = positions(catalogue.as_deref()).unwrap_or_default();
        Self {
            db,
            db_name,
            actor,
            sources,
            catalogue,
            held_at: [AtomicU64::new(published), AtomicU64::new(settled)],
            withheld: sources.iter().map(|_| AtomicBool::new(false)).collect(),
        }
    }

    /// A superuser passes every check, whatever the record says.
    pub(crate) fn unrestricted(&self) -> bool {
        matches!(self.actor, Actor::System | Actor::Admin(_))
    }

    /// Whether changes of source `ordinal` still go to this subscriber.
    pub(crate) fn delivers(&self, ordinal: usize) -> bool {
        self.withheld
            .get(ordinal)
            .is_some_and(|withheld| !withheld.load(Ordering::Acquire))
    }

    /// Whether every source whose table is still under its name is readable.
    /// Sources whose table left it are marked withheld.
    pub(crate) async fn hold(&self, watch: &DictionaryWatch) -> bool {
        let now = positions(self.catalogue.as_deref());
        let held_at = [
            self.held_at[0].load(Ordering::Acquire),
            self.held_at[1].load(Ordering::Acquire),
        ];
        if now == Some(held_at) {
            return true;
        }
        for (ordinal, source) in self.sources.iter().enumerate() {
            let path = ResourcePath::Table {
                db: self.db_name.to_string(),
                store: source.table.repo.clone(),
                table: source.table.table.clone(),
            };
            let readable = self
                .db
                .authorize_access(self.actor, &path, Action::Read)
                .await
                .is_ok();
            // Looked up after the check: a drop removes the table before its
            // record, so a check that found no record finds no table either.
            if watch.holds(self.db, self.db_name, ordinal) {
                if !readable {
                    return false;
                }
            } else if !self.unrestricted() {
                self.withheld[ordinal].store(true, Ordering::Release);
            }
        }
        if let Some([published, settled]) = now {
            self.held_at[0].store(published, Ordering::Release);
            self.held_at[1].store(settled, Ordering::Release);
        }
        true
    }
}

/// Publication alone misses a commit that lands under an already published
/// one; the settled floor moves for that.
fn positions(catalogue: Option<&RepoTxGate>) -> Option<[u64; 2]> {
    catalogue.map(|gate| [gate.last_committed(), gate.visible_floor()])
}
