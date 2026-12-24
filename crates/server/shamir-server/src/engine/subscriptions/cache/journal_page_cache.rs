//! Journal pages shared by the subscriptions of one repository: S of them
//! behind one commit read and decode it once.
//!
//! Only what the journal holds is shared. What a subscription may see is
//! decided by that subscription, on its own copy, at delivery.

use std::future::Future;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock};

use shamir_collections::THasher;
use shamir_db::engine::BoundedJournalRead;
use shamir_tunables::instance_defaults::JOURNAL_PAGE_CACHE_BYTES;
use shamir_tx::JournalRead;
use tokio::sync::OnceCell;

static GLOBAL: LazyLock<JournalPageCache> =
    LazyLock::new(|| JournalPageCache::new(JOURNAL_PAGE_CACHE_BYTES));

/// The cache of the server's subscriptions.
pub(crate) fn journal_pages() -> &'static JournalPageCache {
    &GLOBAL
}

/// `(completion watermark, retention cut)`: a page is of use only while both
/// stand. Both only grow.
pub(crate) type JournalStamp = (u64, u64);

/// A page being loaded or held, shared by whoever asks for it.
type PageCell = Arc<OnceCell<Arc<BoundedJournalRead>>>;

/// The pages of one repository at one stamp, by first version.
struct Generation {
    stamp: JournalStamp,
    pages: scc::HashMap<u64, PageCell, THasher>,
    retained: AtomicUsize,
    total: Arc<AtomicUsize>,
}

impl Drop for Generation {
    fn drop(&mut self) {
        self.total
            .fetch_sub(self.retained.load(Ordering::Relaxed), Ordering::Relaxed);
    }
}

pub(crate) struct JournalPageCache {
    repos: scc::HashMap<u64, Arc<Generation>, THasher>,
    bytes: Arc<AtomicUsize>,
    budget: usize,
}

impl JournalPageCache {
    pub(crate) fn new(budget: usize) -> Self {
        Self {
            repos: scc::HashMap::with_hasher(THasher::default()),
            bytes: Arc::new(AtomicUsize::new(0)),
            budget,
        }
    }

    /// Bytes of the pages held.
    #[cfg(test)]
    pub(crate) fn retained_bytes(&self) -> usize {
        self.bytes.load(Ordering::Relaxed)
    }

    /// The page of `repo_instance` from version `from`: the shared one, else
    /// `load`, which concurrent callers run once between them.
    /// cancel-safe: yes — a cancelled load leaves the cell empty for the next.
    pub(crate) async fn page<F, Fut>(
        &self,
        repo_instance: u64,
        stamp: JournalStamp,
        from: u64,
        load: F,
    ) -> Result<BoundedJournalRead, String>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<BoundedJournalRead, String>>,
    {
        let Some(generation) = self.generation(repo_instance, stamp) else {
            return load().await;
        };
        let cell = Arc::clone(generation.pages.entry_sync(from).or_default().get());
        let mut loaded = false;
        let page = cell
            .get_or_try_init(|| {
                loaded = true;
                async move { load().await.map(Arc::new) }
            })
            .await?;
        if loaded {
            self.keep_or_drop(&generation, from, page);
        }
        Ok(copy_of(page))
    }

    /// `None` when the caller's stamp is behind the one already held.
    fn generation(&self, repo_instance: u64, stamp: JournalStamp) -> Option<Arc<Generation>> {
        let fresh = || {
            Arc::new(Generation {
                stamp,
                pages: scc::HashMap::with_hasher(THasher::default()),
                retained: AtomicUsize::new(0),
                total: Arc::clone(&self.bytes),
            })
        };
        let mut held = self.repos.entry_sync(repo_instance).or_insert_with(&fresh);
        if held.get().stamp < stamp {
            *held.get_mut() = fresh();
        }
        (held.get().stamp == stamp).then(|| Arc::clone(held.get()))
    }

    /// An unsettled page is read again; one that does not fit is not held.
    fn keep_or_drop(&self, generation: &Generation, from: u64, page: &BoundedJournalRead) {
        let size = page_bytes(page);
        if !page.confirmed || page.read.gap_at.is_some() || size > self.budget {
            generation.pages.remove_sync(&from);
            return;
        }
        generation.retained.fetch_add(size, Ordering::Relaxed);
        if self.bytes.fetch_add(size, Ordering::Relaxed) + size > self.budget {
            // Idle repositories must not hold the room for good.
            generation.pages.remove_sync(&from);
            self.repos.retain_sync(|_, _| false);
        }
    }
}

fn copy_of(page: &BoundedJournalRead) -> BoundedJournalRead {
    BoundedJournalRead {
        read: JournalRead {
            events: page.read.events.clone(),
            gap_at: page.read.gap_at,
        },
        sampled_w: page.sampled_w,
        bound: page.bound,
        confirmed: page.confirmed,
    }
}

/// Approximate heap size of a decoded page.
fn page_bytes(page: &BoundedJournalRead) -> usize {
    let events = page.read.events.iter().map(|event| {
        let changes = event.changes.iter().map(|change| {
            64 + change.table.len()
                + change.key.len()
                + change.value.as_ref().map_or(0, |v| v.len())
        });
        96 + event.repo.len() + 40 * event.table_incarnations.len() + changes.sum::<usize>()
    });
    64 + events.sum::<usize>()
}
