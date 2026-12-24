//! Result type of [`super::RepoChangefeed::read_from`] and the resumable
//! pull wrapper that produces it.

use std::sync::atomic::Ordering;
use std::sync::Arc;

use shamir_storage::error::{DbError, DbResult};
use tokio::sync::oneshot;

use super::{ChangelogEvent, ChangelogStore, JournalMsg, RepoChangefeed};

/// Decode one stored row; `None` if it is not exactly one event.
pub fn decode_journal_event(bytes: &[u8]) -> Option<ChangelogEvent> {
    let mut reader = std::io::Cursor::new(bytes);
    let mut de = rmp_serde::Deserializer::new(&mut reader);
    let event = serde::Deserialize::deserialize(&mut de).ok()?;
    (reader.position() as usize == bytes.len()).then_some(event)
}

/// Result of a [`RepoChangefeed::read_from`] call.
///
/// `gap_at` is `Some(max(from_version, first_missing))` while the cursor is
/// at or before the invalidation horizon. The consumer must snapshot resync
/// rather than trusting the journal for an unbroken history.
pub struct JournalRead {
    /// Events read from the journal.
    pub events: Vec<ChangelogEvent>,
    /// `Some(v)` if a gap is known at version `v >= from_version`.
    pub gap_at: Option<u64>,
}

impl RepoChangefeed {
    /// Retention cut F: versions `<= F` are gone and reads from them report a gap.
    pub fn cut_horizon(&self) -> u64 {
        self.cut_horizon.load(Ordering::Acquire)
    }

    /// Seed the cut loaded from durable storage, before the feed is shared.
    pub fn restore_cut_horizon(&self, through: u64) {
        self.cut_horizon.fetch_max(through, Ordering::AcqRel);
    }

    /// Store the cut durably, then publish it. Rows may be deleted only after
    /// this returns `Ok`.
    /// cancel-safe: NO — after admission the writer finishes on its own.
    pub async fn record_cut(&self, through: u64) -> DbResult<()> {
        let (ack, result) = oneshot::channel();
        self.journal_tx
            .send(JournalMsg::Cut {
                through,
                horizon: Arc::clone(&self.cut_horizon),
                ack,
            })
            .await
            .map_err(|_| DbError::Storage("changefeed writer closed".into()))?;
        result
            .await
            .map_err(|_| DbError::Storage("cut acknowledgement lost".into()))?
            .map_err(|e| DbError::Storage(e.to_string()))?;
        self.notify_tail_waiters();
        Ok(())
    }

    /// Read up to `limit` journal events with `commit_version >=
    /// from_version`, ascending. Resumable pull: a consumer that processed
    /// through version V calls `read_from(V + 1, n)` to continue.
    ///
    /// Returns a [`JournalRead`] that carries the events AND a `gap_at` field.
    /// When `gap_at` is `Some(v)` a known-dropped version `v >= from_version`
    /// exists — the journal is not contiguous from `from_version` and the
    /// consumer must perform a full snapshot resync instead of trusting it for
    /// an unbroken history.
    pub async fn read_from(
        &self,
        store: &Arc<dyn ChangelogStore>,
        from_version: u64,
        limit: usize,
    ) -> JournalRead {
        self.read_from_bounded(store, from_version, limit, u64::MAX)
            .await
    }
}
