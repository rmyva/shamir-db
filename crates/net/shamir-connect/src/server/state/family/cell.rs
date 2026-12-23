//! Per-family cell holding the live generation snapshot and admission state.

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;

use arc_swap::AsRaw as _;
use arc_swap::{ArcSwap, ArcSwapOption};
use smallvec::SmallVec;

use crate::common::handle::{
    ConnectionNonce, Generation, GenerationNonce, HandleDigest, SessionHandle, SessionIdentity,
};

use super::error::FamilyError;
use super::snapshot::{FamilyGenerationSnapshot, FamilyLimits, MAX_FAMILIES_PER_USER};

/// An admitted request permit; dropping it releases the admission slot.
pub struct AdmissionPermit {
    counter: Arc<AtomicUsize>,
    snapshot: Arc<FamilyGenerationSnapshot>,
}

impl core::fmt::Debug for AdmissionPermit {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("AdmissionPermit")
            .field("generation", &self.snapshot.generation.as_u64())
            .field("internal_identity", &"<REDACTED>")
            .field("handle", &"<REDACTED>")
            .finish()
    }
}

impl AdmissionPermit {
    /// Generation admitted by this permit.
    pub fn generation(&self) -> Generation {
        self.snapshot.generation
    }

    /// Internal session identity admitted by this permit.
    pub fn internal_identity(&self) -> SessionIdentity {
        self.snapshot.internal_identity
    }

    /// Session handle admitted by this permit.
    pub fn handle(&self) -> SessionHandle {
        self.snapshot.handle
    }

    /// Generation nonce admitted by this permit.
    pub fn generation_nonce(&self) -> GenerationNonce {
        self.snapshot.generation_nonce
    }

    /// Connection nonce admitted by this permit.
    pub fn connection_nonce(&self) -> ConnectionNonce {
        self.snapshot.connection_nonce
    }

    /// Snapshot admitted by this permit.
    pub fn snapshot(&self) -> &FamilyGenerationSnapshot {
        &self.snapshot
    }

    pub(crate) fn snapshot_arc(&self) -> &Arc<FamilyGenerationSnapshot> {
        &self.snapshot
    }

    /// Owner user id.
    pub fn user_id(&self) -> [u8; 16] {
        self.snapshot.user_id
    }

    /// Credential key identifier.
    pub fn credential_id(&self) -> &str {
        &self.snapshot.credential_id
    }
}

impl Drop for AdmissionPermit {
    fn drop(&mut self) {
        self.counter.fetch_sub(1, Ordering::AcqRel);
    }
}

pub(crate) struct UserFamilies {
    pub ids: SmallVec<[SessionIdentity; MAX_FAMILIES_PER_USER]>,
}

impl UserFamilies {
    pub(crate) fn new(identity: SessionIdentity) -> Self {
        let mut ids = SmallVec::new();
        ids.push(identity);
        Self { ids }
    }
}

/// Why a family detaches the connection serving it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Detach {
    /// A reconnect moved the family elsewhere: stop at once.
    Superseded,
    /// Logout, kick or revocation: nothing new is read; admitted work may finish.
    Ended,
}

/// The connection serving one generation of a family.
pub(crate) struct ConnectionOwner {
    pub generation: u64,
    pub on_detach: Box<dyn Fn(Detach) + Send + Sync>,
}

/// The REST session of a family: a second handle, valid for one generation.
pub(crate) struct RestBinding {
    pub family_generation: u64,
    pub snapshot: Arc<FamilyGenerationSnapshot>,
}

/// Lock-free state cell for one session family.
pub(crate) struct SessionFamilyCell {
    owner: ArcSwapOption<ConnectionOwner>,
    rest: ArcSwapOption<RestBinding>,
    snapshot: ArcSwap<FamilyGenerationSnapshot>,
    revoked: AtomicBool,
    ended: AtomicBool,
    active_admissions: Arc<AtomicUsize>,
    last_activity_ns: AtomicU64,
}

impl SessionFamilyCell {
    pub(crate) fn new(snapshot: FamilyGenerationSnapshot, now_ns: u64) -> Self {
        Self {
            owner: ArcSwapOption::const_empty(),
            rest: ArcSwapOption::const_empty(),
            snapshot: ArcSwap::from_pointee(snapshot),
            revoked: AtomicBool::new(false),
            ended: AtomicBool::new(false),
            active_admissions: Arc::new(AtomicUsize::new(0)),
            last_activity_ns: AtomicU64::new(now_ns),
        }
    }

    /// Record the serving connection; a newer generation's owner stays.
    pub(crate) fn set_owner(&self, owner: Arc<ConnectionOwner>) {
        self.owner.rcu(|current| match current {
            Some(newer) if newer.generation > owner.generation => Some(Arc::clone(newer)),
            _ => Some(Arc::clone(&owner)),
        });
    }

    /// Tell the owner of any generation before `generation`, once, that
    /// its connection is superseded.
    pub(crate) fn supersede_owners_before(&self, generation: u64) {
        let previous = self.owner.rcu(|current| match current {
            Some(owner) if owner.generation >= generation => Some(Arc::clone(owner)),
            _ => None,
        });
        if let Some(owner) = previous.as_ref().filter(|o| o.generation < generation) {
            (owner.on_detach)(Detach::Superseded);
        }
    }

    /// Mark the family ended and detach its connection.
    pub(crate) fn end(&self) {
        self.ended.store(true, Ordering::SeqCst);
        self.detach_ended();
    }

    pub(crate) fn is_ended(&self) -> bool {
        self.ended.load(Ordering::SeqCst)
    }

    /// Tell the owner, once, that the family has ended.
    pub(crate) fn detach_ended(&self) {
        if let Some(owner) = self.owner.swap(None) {
            (owner.on_detach)(Detach::Ended);
        }
    }

    pub(crate) fn load_snapshot(&self) -> Arc<FamilyGenerationSnapshot> {
        self.snapshot.load_full()
    }

    /// The live generation behind `digest`: the stream one, or the REST
    /// session opened against it.
    pub(crate) fn snapshot_for_digest(
        &self,
        digest: &HandleDigest,
    ) -> Option<Arc<FamilyGenerationSnapshot>> {
        let primary = self.load_snapshot();
        if primary.handle_digest == *digest {
            return Some(primary);
        }
        self.live_rest(&primary)
            .filter(|rest| rest.handle_digest == *digest)
    }

    /// The REST session of the live generation.
    pub(crate) fn rest_snapshot(&self) -> Option<Arc<FamilyGenerationSnapshot>> {
        self.live_rest(&self.load_snapshot())
    }

    fn live_rest(
        &self,
        primary: &FamilyGenerationSnapshot,
    ) -> Option<Arc<FamilyGenerationSnapshot>> {
        self.rest
            .load()
            .as_ref()
            .filter(|rest| rest.family_generation == primary.generation.as_u64())
            .map(|rest| Arc::clone(&rest.snapshot))
    }

    /// Whether `snapshot` is still the stream or REST generation in force.
    pub(crate) fn is_current(&self, snapshot: &Arc<FamilyGenerationSnapshot>) -> bool {
        let primary = self.load_snapshot();
        Arc::ptr_eq(&primary, snapshot)
            || self
                .live_rest(&primary)
                .is_some_and(|rest| Arc::ptr_eq(&rest, snapshot))
    }

    /// Install a REST session; returns the one it replaces.
    pub(crate) fn swap_rest(&self, rest: Option<Arc<RestBinding>>) -> Option<Arc<RestBinding>> {
        self.rest.swap(rest)
    }

    /// Remove and return a REST session of a generation before `generation`.
    pub(crate) fn drop_rest_before(&self, generation: u64) -> Option<Arc<RestBinding>> {
        let previous = self.rest.rcu(|current| match current {
            Some(rest) if rest.family_generation >= generation => Some(Arc::clone(rest)),
            _ => None,
        });
        previous.filter(|rest| rest.family_generation < generation)
    }

    pub(crate) fn compare_generation(
        &self,
        expect: &Arc<FamilyGenerationSnapshot>,
        new: Arc<FamilyGenerationSnapshot>,
    ) -> bool {
        let guard = self.snapshot.compare_and_swap(expect, new);
        let swapped = std::ptr::eq(guard.as_raw(), expect.as_raw());
        drop(guard);
        swapped
    }

    pub(crate) fn is_revoked(&self) -> bool {
        self.revoked.load(Ordering::Acquire)
    }

    pub(crate) fn revoke(&self) {
        self.revoked.store(true, Ordering::SeqCst);
    }

    pub(crate) fn is_expired(
        &self,
        snapshot: &FamilyGenerationSnapshot,
        now_ns: u64,
        limits: &FamilyLimits,
    ) -> bool {
        now_ns
            > snapshot
                .created_at_ns
                .saturating_add(limits.absolute_ttl_ns)
            || now_ns > self.last_activity_ns().saturating_add(limits.idle_ttl_ns)
    }

    pub(crate) fn touch_activity(&self, now_ns: u64) {
        self.last_activity_ns.fetch_max(now_ns, Ordering::Relaxed);
    }

    #[cfg(feature = "test-util")]
    pub(crate) fn backdate_activity(&self, by_ns: u64) {
        self.last_activity_ns.fetch_sub(by_ns, Ordering::AcqRel);
    }

    pub(crate) fn active_admissions(&self) -> usize {
        self.active_admissions.load(Ordering::Acquire)
    }

    pub(crate) fn last_activity_ns(&self) -> u64 {
        self.last_activity_ns.load(Ordering::Acquire)
    }

    pub(crate) fn try_acquire(
        &self,
        snapshot: Arc<FamilyGenerationSnapshot>,
        expected_digest: &HandleDigest,
        now_ns: u64,
        limits: &FamilyLimits,
    ) -> Result<AdmissionPermit, FamilyError> {
        if self.is_revoked() {
            return Err(FamilyError::Revoked);
        }
        if snapshot.handle_digest != *expected_digest {
            return Err(FamilyError::UnknownHandle);
        }
        if self.is_expired(&snapshot, now_ns, limits) {
            return Err(FamilyError::Expired);
        }
        if limits.max_admissions_per_family == 0 {
            return Err(FamilyError::AdmissionLimitReached);
        }
        loop {
            let current = self.active_admissions.load(Ordering::Acquire);
            if current >= limits.max_admissions_per_family {
                return Err(FamilyError::AdmissionLimitReached);
            }
            match self.active_admissions.compare_exchange_weak(
                current,
                current + 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => break,
                Err(_) => continue,
            }
        }

        // Revalidate after the increment and roll back on any failure.
        if self.is_revoked() {
            self.release();
            return Err(FamilyError::Revoked);
        }
        if !self.is_current(&snapshot) {
            self.release();
            return Err(FamilyError::StaleGeneration);
        }
        if self.is_expired(&snapshot, now_ns, limits) {
            self.release();
            return Err(FamilyError::Expired);
        }
        if snapshot.handle_digest != *expected_digest {
            self.release();
            return Err(FamilyError::UnknownHandle);
        }

        Ok(AdmissionPermit {
            counter: Arc::clone(&self.active_admissions),
            snapshot,
        })
    }

    fn release(&self) {
        self.active_admissions.fetch_sub(1, Ordering::AcqRel);
    }
}
