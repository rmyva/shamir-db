//! Server-wide budget for the bytes of request bodies.
//!
//! It is separate from the response budget, and a request gives its bytes back
//! before its reply is queued: a request holding them may wait for response
//! bytes, but whoever holds response bytes never waits for these.
//!
//! One signed-in account cannot take the whole budget: every charged body is
//! also counted against the account's share of the cap (CR #2597). The
//! global cap itself is unchanged and stays exact.

use std::sync::LazyLock;
use std::time::Duration;

use futures_util::FutureExt;
use scc::HashMap as SccHashMap;
use shamir_collections::THasher;
use std::sync::Arc;

use crate::byte_budget::{ByteBudget, ByteBudgetGuard};
use crate::framer::FramerError;

/// Bytes of request bodies the process holds at once.
pub const MAX_INFLIGHT_REQUEST_BYTES: usize = 256 * 1024 * 1024;
/// Bodies up to this size are not charged, so they never wait for big ones.
pub const UNCHARGED_REQUEST_BYTES: usize = 64 * 1024;
/// How long a body waits for room, and how long a charged one may take to arrive.
const REQUEST_BUDGET_TIMEOUT: Duration = Duration::from_secs(30);
/// The cap is divided into this many equal shares; one account never holds
/// more than its share at once, so 16 sessions of the same account cannot
/// take the whole ingress budget.
pub const SHARE_HOLDERS_PER_BUDGET: usize = 16;

static PROCESS_BYTES: LazyLock<ByteBudget> =
    LazyLock::new(|| ByteBudget::new(Some(MAX_INFLIGHT_REQUEST_BYTES)));

static PROCESS_SHARES: LazyLock<Arc<ShareLedger>> = LazyLock::new(|| {
    Arc::new(ShareLedger::new(
        MAX_INFLIGHT_REQUEST_BYTES / SHARE_HOLDERS_PER_BUDGET,
    ))
});

/// Per-account usage ledger over one budget. The charge runs under the
/// account's entry lock, so a holder's total is exact.
struct ShareLedger {
    share: usize,
    usage: SccHashMap<[u8; 16], usize, THasher>,
}

impl ShareLedger {
    fn new(share: usize) -> Self {
        Self {
            share,
            usage: SccHashMap::with_hasher(THasher::default()),
        }
    }
}

/// A charged body's share of the budget for one account. Released on drop;
/// an entry that falls back to zero is removed while its lock is held.
pub struct ShareLease {
    ledger: Arc<ShareLedger>,
    holder: [u8; 16],
    bytes: usize,
}

impl Drop for ShareLease {
    fn drop(&mut self) {
        let mut entry = self.ledger.usage.entry_sync(self.holder).or_insert(0);
        // The lease owns exactly `bytes` of the entry, so no underflow.
        *entry -= self.bytes;
        if *entry == 0 {
            let _ = entry.remove_entry();
        }
    }
}

/// The reservation a charged request body holds: the global bytes and, when
/// an account is bound, that account's share lease. Held for the whole
/// arrival of the body and its dispatch; released together on drop.
pub struct AdmittedRequest {
    _budget: Option<ByteBudgetGuard>,
    _lease: Option<ShareLease>,
}

/// The budget a connection takes its request bodies from. A clone carries
/// the same global bytes and share ledger; the holder is stamped on the
/// connection's own copy before its first frame.
#[derive(Clone)]
pub struct RequestBudget {
    bytes: ByteBudget,
    shares: Arc<ShareLedger>,
    timeout: Duration,
    holder: Option<[u8; 16]>,
}

impl Default for RequestBudget {
    /// The budget and share ledger all listeners of this process share.
    fn default() -> Self {
        Self {
            bytes: PROCESS_BYTES.clone(),
            shares: PROCESS_SHARES.clone(),
            timeout: REQUEST_BUDGET_TIMEOUT,
            holder: None,
        }
    }
}

impl RequestBudget {
    /// A budget over `bytes`, waiting at most `timeout`. The per-account
    /// share is `cap / SHARE_HOLDERS_PER_BUDGET` (no share when unbounded).
    pub fn new(bytes: ByteBudget, timeout: Duration) -> Self {
        Self {
            shares: Arc::new(match bytes.cap() {
                Some(cap) => ShareLedger::new(cap / SHARE_HOLDERS_PER_BUDGET),
                None => ShareLedger::new(usize::MAX),
            }),
            bytes,
            timeout,
            holder: None,
        }
    }

    /// Stamp the account this connection authenticates as, before its first
    /// frame is charged.
    pub fn set_holder(&mut self, user_id: &[u8; 16]) {
        self.holder = Some(*user_id);
    }

    /// The deadline for the wait, and for the arrival of a charged body.
    pub fn timeout(&self) -> Duration {
        self.timeout
    }

    /// Charge a body of `len` bytes for this connection's account before any
    /// byte of the body is read. `None` for an uncharged small body;
    /// [`FramerError::Busy`] when the account's share is spent or no room
    /// came in time.
    pub async fn admit(&self, len: usize) -> Result<Option<AdmittedRequest>, FramerError> {
        match self.holder {
            Some(holder) => self.admit_for(holder, len).await,
            None => self.admit_unshared(len).await,
        }
    }

    /// Charge a body of `len` bytes against `holder`'s account share — used
    /// by the REST verifier, which resolves the account per request.
    pub async fn admit_for(
        &self,
        holder: [u8; 16],
        len: usize,
    ) -> Result<Option<AdmittedRequest>, FramerError> {
        if self.bytes.cap().is_none() || len <= UNCHARGED_REQUEST_BYTES {
            return self.admit_unshared(len).await;
        }
        let Some(lease) = self.shares.charge(holder, len) else {
            return Err(FramerError::Busy);
        };
        let mut admitted = self.admit_unshared(len).await?;
        if let Some(a) = &mut admitted {
            a._lease = Some(lease);
        }
        Ok(admitted)
    }

    /// Non-blocking charge for `holder`'s body — used by the REST verifier,
    /// which must not park a connection worker behind the global gate.
    pub fn try_admit_for(
        &self,
        holder: [u8; 16],
        len: usize,
    ) -> Result<Option<AdmittedRequest>, FramerError> {
        if self.bytes.cap().is_none() || len <= UNCHARGED_REQUEST_BYTES {
            return self.try_unshared_admit(len);
        }
        let Some(lease) = self.shares.charge(holder, len) else {
            return Err(FramerError::Busy);
        };
        let mut admitted = self.try_unshared_admit(len)?;
        if let Some(a) = &mut admitted {
            a._lease = Some(lease);
        }
        Ok(admitted)
    }

    /// Globally charged only: no authenticated account, or an unbounded
    /// budget (in which case `acquire` never waits).
    async fn admit_unshared(&self, len: usize) -> Result<Option<AdmittedRequest>, FramerError> {
        if len <= UNCHARGED_REQUEST_BYTES {
            return Ok(None);
        }
        self.bytes
            .acquire_within(len, self.timeout)
            .await
            .map(|guard| {
                Some(AdmittedRequest {
                    _budget: Some(guard),
                    _lease: None,
                })
            })
            .ok_or(FramerError::Busy)
    }

    /// One-shot poll of the global gate (no wait, no timer): room exists or
    /// refuse.
    fn try_unshared_admit(&self, len: usize) -> Result<Option<AdmittedRequest>, FramerError> {
        if len <= UNCHARGED_REQUEST_BYTES {
            return Ok(None);
        }
        match self.bytes.acquire(len).now_or_never() {
            Some(guard) => Ok(Some(AdmittedRequest {
                _budget: Some(guard),
                _lease: None,
            })),
            None => Err(FramerError::Busy),
        }
    }
}

impl ShareLedger {
    /// Charge `bytes` against `holder` under the entry lock; `None` when the
    /// holder's share would be exceeded. The entry guard is dropped before
    /// returning, never held across the caller's global wait.
    fn charge(self: &Arc<Self>, holder: [u8; 16], bytes: usize) -> Option<ShareLease> {
        if bytes > self.share {
            return None;
        }
        let mut entry = self.usage.entry_sync(holder).or_insert(0);
        let total = entry.checked_add(bytes)?;
        if total > self.share {
            return None;
        }
        *entry = total;
        drop(entry);
        Some(ShareLease {
            ledger: Arc::clone(self),
            holder,
            bytes,
        })
    }
}
