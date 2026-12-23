//! Concurrent one-use REST nonce store, keyed by session family.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

use scc::hash_map::Entry;
use scc::HashMap;
use shamir_collections::THasher;
use thiserror::Error;

use crate::common::handle::{SessionHandle, SessionIdentity};
use crate::server::family::cell::AdmissionPermit;
use crate::server::family::error::FamilyError;
use crate::server::family::snapshot::FamilyGenerationSnapshot;
use crate::server::family::store::SessionFamilyStore;

use super::audience::is_rest_audience;
use super::layout::{MAX_OUTSTANDING_REST_NONCES, REST_NONCE_TTL_NS};
use super::nonce::{RestNonce, RestNonceRecord};

/// Buckets allowed beyond the number of families before dead ones are swept.
const DEAD_BUCKET_SLACK: usize = 64;

/// REST nonce issuance/consumption failures.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum RestNonceError {
    /// Session family store failure.
    #[error("session family: {0}")]
    Family(#[from] FamilyError),
    /// Rest nonce cap reached for family.
    #[error("rest nonce cap reached for family")]
    CapReached,
    /// Rest nonce unknown or already used.
    #[error("rest nonce unknown or already used")]
    UnknownOrUsed,
    /// Rest nonce expired.
    #[error("rest nonce expired")]
    Expired,
    /// Rest nonce bound to a stale session generation.
    #[error("rest nonce bound to a stale session generation")]
    StaleGeneration,
    /// Audience is not the configured REST audience.
    #[error("audience is not the configured REST audience")]
    WrongAudience,
    /// The family has no REST session for its live generation.
    #[error("no rest session is open for this session family")]
    NoRestSession,
    /// Rest nonce entropy unavailable.
    #[error("rest nonce entropy unavailable")]
    Entropy,
}

/// Per-family outstanding nonce bucket with an atomic occupancy mirror.
struct NonceBucket {
    /// Outstanding nonces keyed by raw nonce bytes.
    nonces: HashMap<[u8; 32], RestNonceRecord, THasher>,
    /// Atomic occupancy mirror (never `scc::len`).
    count: AtomicUsize,
}

impl NonceBucket {
    fn new() -> Self {
        Self {
            nonces: HashMap::with_hasher(THasher::default()),
            count: AtomicUsize::new(0),
        }
    }

    fn reserve(&self, max: usize) -> Result<CountReservation<'_>, RestNonceError> {
        if max == 0 {
            return Err(RestNonceError::CapReached);
        }
        self.count
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                if n < max {
                    Some(n + 1)
                } else {
                    None
                }
            })
            .map_err(|_| RestNonceError::CapReached)?;
        Ok(CountReservation {
            count: &self.count,
            committed: false,
        })
    }

    /// Remove one nonce; `false` when it was not there.
    fn remove(&self, key: &[u8; 32]) -> bool {
        let removed = self.nonces.remove_sync(key).is_some();
        if removed {
            self.count.fetch_sub(1, Ordering::AcqRel);
        }
        removed
    }

    fn prune_expired(&self, now_ns: u64) {
        let mut expired = Vec::new();
        self.nonces.iter_sync(|key, record| {
            if now_ns > record.expires_at_ns {
                expired.push(*key);
            }
            true
        });
        for key in expired {
            self.remove(&key);
        }
    }
}

/// Scoped occupancy permit for a nonce bucket.
struct CountReservation<'a> {
    count: &'a AtomicUsize,
    committed: bool,
}

impl CountReservation<'_> {
    fn commit(mut self) {
        self.committed = true;
    }
}

impl Drop for CountReservation<'_> {
    fn drop(&mut self) {
        if !self.committed {
            self.count.fetch_sub(1, Ordering::AcqRel);
        }
    }
}

/// Concurrent one-use REST nonce store keyed by session family identity.
///
/// The occupancy mirror is an atomic counter per family; `scc::HashMap::len`
/// is never used.
pub struct RestNonceStore {
    /// Nonce buckets keyed by internal session identity.
    per_family: HashMap<SessionIdentity, Arc<NonceBucket>, THasher>,
    /// Atomic mirror of the number of buckets.
    buckets: AtomicUsize,
    /// Maximum outstanding nonces per family (clamped to the global cap).
    max_per_family: usize,
    /// Nonce time-to-live in nanoseconds (clamped to the global maximum).
    nonce_ttl_ns: u64,
}

impl core::fmt::Debug for RestNonceStore {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("RestNonceStore")
            .field("max_per_family", &self.max_per_family)
            .field("nonce_ttl_ns", &self.nonce_ttl_ns)
            .finish()
    }
}

impl Default for RestNonceStore {
    fn default() -> Self {
        Self::new()
    }
}

impl RestNonceStore {
    /// Create a store with the default REST nonce limits.
    pub fn new() -> Self {
        Self::with_limits(MAX_OUTSTANDING_REST_NONCES, REST_NONCE_TTL_NS)
    }

    /// Create a store with explicit limits, clamped to the global caps
    /// (at most 32 outstanding nonces, at most 30 seconds TTL).
    pub fn with_limits(max_per_family: usize, nonce_ttl_ns: u64) -> Self {
        Self {
            per_family: HashMap::with_hasher(THasher::default()),
            buckets: AtomicUsize::new(0),
            max_per_family: max_per_family.min(MAX_OUTSTANDING_REST_NONCES),
            nonce_ttl_ns: nonce_ttl_ns.min(REST_NONCE_TTL_NS),
        }
    }

    /// The configured per-family nonce cap.
    pub fn max_per_family(&self) -> usize {
        self.max_per_family
    }

    /// The configured nonce time-to-live in nanoseconds.
    pub fn nonce_ttl_ns(&self) -> u64 {
        self.nonce_ttl_ns
    }

    fn bucket_for(
        &self,
        families: &SessionFamilyStore,
        identity: SessionIdentity,
    ) -> Arc<NonceBucket> {
        let (bucket, created) = match self.per_family.entry_sync(identity) {
            Entry::Occupied(o) => (Arc::clone(o.get()), false),
            Entry::Vacant(v) => {
                let bucket = Arc::new(NonceBucket::new());
                v.insert_entry(Arc::clone(&bucket));
                (bucket, true)
            }
        };
        if created
            && self.buckets.fetch_add(1, Ordering::AcqRel)
                >= families.family_count().saturating_add(DEAD_BUCKET_SLACK)
        {
            self.prune_dead(families);
        }
        bucket
    }

    /// Drop the buckets of families that no longer exist.
    fn prune_dead(&self, families: &SessionFamilyStore) {
        let mut dead = Vec::new();
        self.per_family.iter_sync(|identity, _| {
            if !families.has_family(identity) {
                dead.push(*identity);
            }
            true
        });
        for identity in dead {
            self.cancel_family(&identity);
        }
    }

    /// Store one fresh nonce bound to `snapshot` in `bucket`.
    fn insert_nonce(
        &self,
        bucket: &NonceBucket,
        snapshot: &FamilyGenerationSnapshot,
        now_ns: u64,
    ) -> Result<RestNonce, RestNonceError> {
        let reservation = bucket.reserve(self.max_per_family)?;
        let expires_at_ns = now_ns.saturating_add(self.nonce_ttl_ns);
        for _ in 0..4 {
            let Ok(nonce) = RestNonce::try_generate() else {
                return Err(RestNonceError::Entropy);
            };
            let record = RestNonceRecord {
                handle_digest: snapshot.handle_digest,
                generation: snapshot.generation.as_u64(),
                generation_nonce: *snapshot.generation_nonce.as_bytes(),
                audience: snapshot.audience.clone(),
                expires_at_ns,
                claimed: AtomicBool::new(false),
            };
            if bucket.nonces.insert_sync(*nonce.as_bytes(), record).is_ok() {
                reservation.commit();
                return Ok(nonce);
            }
        }
        Err(RestNonceError::Entropy)
    }

    /// Issue a one-use REST nonce for the live generation of `handle`.
    ///
    /// Requires a canonical REST audience matching the live generation's
    /// audience; a per-family occupancy cap and a TTL bound the issuance.
    pub fn issue(
        &self,
        families: &SessionFamilyStore,
        handle: &SessionHandle,
        expected_audience: &str,
        now_ns: u64,
    ) -> Result<RestNonce, RestNonceError> {
        if !is_rest_audience(expected_audience) {
            return Err(RestNonceError::WrongAudience);
        }
        let permit = families.admit(handle, now_ns)?;
        let snapshot = permit.snapshot();
        if snapshot.audience != expected_audience {
            return Err(RestNonceError::WrongAudience);
        }
        let bucket = self.bucket_for(families, snapshot.internal_identity);
        bucket.prune_expired(now_ns);
        self.insert_nonce(&bucket, snapshot, now_ns)
    }

    /// Issue up to `count` nonces for the REST session of a family; fewer
    /// when fewer slots are free, [`RestNonceError::CapReached`] when none is.
    pub fn issue_for_family(
        &self,
        families: &SessionFamilyStore,
        identity: &SessionIdentity,
        count: usize,
        now_ns: u64,
    ) -> Result<Vec<RestNonce>, RestNonceError> {
        let snapshot = families
            .rest_snapshot(identity, now_ns)
            .ok_or(RestNonceError::NoRestSession)?;
        let bucket = self.bucket_for(families, *identity);
        bucket.prune_expired(now_ns);
        let mut issued = Vec::with_capacity(count.min(self.max_per_family));
        while issued.len() < count {
            match self.insert_nonce(&bucket, &snapshot, now_ns) {
                Ok(nonce) => issued.push(nonce),
                Err(RestNonceError::CapReached) if !issued.is_empty() => break,
                Err(error) => return Err(error),
            }
        }
        Ok(issued)
    }

    /// Claim an outstanding nonce for a request of generation `snapshot`,
    /// before its body is read. While claimed, no second request can use it; a
    /// claim dropped unconsumed frees it again.
    ///
    /// A nonce that is expired or bound to another audience or generation is
    /// burned.
    pub fn claim(
        &self,
        snapshot: &FamilyGenerationSnapshot,
        nonce: &RestNonce,
        expected_audience: &str,
        now_ns: u64,
    ) -> Result<NonceClaim, RestNonceError> {
        let bucket = self
            .per_family
            .read_sync(&snapshot.internal_identity, |_, b| Arc::clone(b))
            .ok_or(RestNonceError::UnknownOrUsed)?;
        let key = *nonce.as_bytes();
        let found = bucket.nonces.read_sync(&key, |_, record| {
            let refusal = if now_ns > record.expires_at_ns {
                Some(RestNonceError::Expired)
            } else if !is_rest_audience(expected_audience)
                || record.audience != expected_audience
                || snapshot.audience != expected_audience
            {
                Some(RestNonceError::WrongAudience)
            } else if record.handle_digest != snapshot.handle_digest
                || record.generation != snapshot.generation.as_u64()
                || record.generation_nonce != *snapshot.generation_nonce.as_bytes()
            {
                Some(RestNonceError::StaleGeneration)
            } else {
                None
            };
            match refusal {
                Some(refusal) => Err(refusal),
                None => record
                    .claimed
                    .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                    .map(|_| record.expires_at_ns)
                    .map_err(|_| RestNonceError::UnknownOrUsed),
            }
        });
        match found {
            None => Err(RestNonceError::UnknownOrUsed),
            Some(Ok(expires_at_ns)) => Ok(NonceClaim {
                bucket,
                key,
                expires_at_ns,
                consumed: false,
            }),
            Some(Err(refusal)) => {
                if refusal != RestNonceError::UnknownOrUsed {
                    bucket.remove(&key);
                }
                Err(refusal)
            }
        }
    }

    /// Consume a one-use REST nonce, returning a fresh admission permit for
    /// the still-live generation it was issued against.
    ///
    /// Exactly one caller wins the map removal; every other caller of the
    /// same nonce fails with [`RestNonceError::UnknownOrUsed`].
    pub fn consume(
        &self,
        families: &SessionFamilyStore,
        handle: &SessionHandle,
        nonce: &RestNonce,
        expected_audience: &str,
        now_ns: u64,
    ) -> Result<AdmissionPermit, RestNonceError> {
        let permit = families.admit(handle, now_ns)?;
        self.claim(permit.snapshot(), nonce, expected_audience, now_ns)?
            .consume(now_ns)?;
        if families.is_live(&permit, now_ns) {
            Ok(permit)
        } else {
            Err(RestNonceError::StaleGeneration)
        }
    }

    /// Drop every outstanding nonce for `identity`; returns the occupancy
    /// mirror value at removal time.
    pub fn cancel_family(&self, identity: &SessionIdentity) -> usize {
        if let Some((_, bucket)) = self.per_family.remove_sync(identity) {
            self.buckets.fetch_sub(1, Ordering::AcqRel);
            bucket.count.load(Ordering::Acquire)
        } else {
            0
        }
    }

    /// Outstanding nonce count for `identity` (atomic mirror).
    pub fn outstanding_for_family(&self, identity: &SessionIdentity) -> usize {
        self.per_family
            .read_sync(identity, |_, b| b.count.load(Ordering::Acquire))
            .unwrap_or(0)
    }
}

/// A nonce reserved by one in-flight request.
pub struct NonceClaim {
    bucket: Arc<NonceBucket>,
    key: [u8; 32],
    expires_at_ns: u64,
    consumed: bool,
}

impl core::fmt::Debug for NonceClaim {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("NonceClaim(<REDACTED>)")
    }
}

impl NonceClaim {
    /// Burn the nonce. It fails when the nonce was cancelled meanwhile or
    /// expired while the request was arriving.
    pub fn consume(mut self, now_ns: u64) -> Result<(), RestNonceError> {
        self.consumed = true;
        if !self.bucket.remove(&self.key) {
            return Err(RestNonceError::UnknownOrUsed);
        }
        if now_ns > self.expires_at_ns {
            return Err(RestNonceError::Expired);
        }
        Ok(())
    }
}

impl Drop for NonceClaim {
    fn drop(&mut self) {
        if !self.consumed {
            self.bucket.nonces.read_sync(&self.key, |_, record| {
                record.claimed.store(false, Ordering::Release);
            });
        }
    }
}
