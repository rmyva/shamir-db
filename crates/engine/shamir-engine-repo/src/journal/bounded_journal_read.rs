use std::sync::{Arc, OnceLock};

use bytes::Bytes;
use shamir_storage::error::DbError;
use shamir_tx::ChangelogError;
use shamir_tx::{ChangelogStore, JournalRead};

/// One ascending journal page, limited to the confirmed completion prefix.
///
/// `bound <= sampled_w`, and `confirmed` is exactly `bound >= sampled_w`.
/// Events belong to the journal prefix at or below `bound`; `gap_at` retains
/// the underlying journal's conservative resynchronization semantics.
/// An empty page proves exhaustion through `bound` only when `confirmed`,
/// `gap_at` is absent, and the requested limit is nonzero. A short page is NOT
/// exhaustion: the storage adapter can stop early at its byte budget.
/// Confirmation establishes completed writes, not per-event fsync durability.
pub struct BoundedJournalRead {
    pub read: JournalRead,
    pub sampled_w: u64,
    pub bound: u64,
    pub confirmed: bool,
}

// read_from_bounded converts range failures to gaps. Observe that same single
// read without changing its decoding/gap policy or doing a second store read.
pub(crate) struct ErrorPreservingJournalStore {
    inner: Arc<dyn ChangelogStore>,
    // `true`: the next event alone exceeds the page budget.
    error: OnceLock<(bool, String)>,
}

impl ErrorPreservingJournalStore {
    pub(crate) fn new(inner: Arc<dyn ChangelogStore>) -> Self {
        Self {
            inner,
            error: OnceLock::new(),
        }
    }

    /// The range failure of the read; `Validation` for an event too large to serve.
    pub(crate) fn error(&self) -> Option<DbError> {
        self.error
            .get()
            .map(|(oversized, message)| match oversized {
                true => DbError::Validation(message.clone()),
                false => DbError::Storage(message.clone()),
            })
    }
}

#[async_trait::async_trait]
impl ChangelogStore for ErrorPreservingJournalStore {
    async fn put(&self, key: Bytes, value: Bytes) -> Result<(), ChangelogError> {
        self.inner.put(key, value).await
    }

    async fn range_from(
        &self,
        from_key: Bytes,
        limit: usize,
    ) -> Result<Vec<Bytes>, ChangelogError> {
        let result = self.inner.range_from(from_key, limit).await;
        if let Err(error) = &result {
            let oversized = matches!(error, ChangelogError::Oversized { .. });
            let _ = self.error.set((oversized, error.to_string()));
        }
        result
    }
}
