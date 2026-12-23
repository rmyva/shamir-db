//! In-memory session family store: open, admit, rotate, reconnect, revoke.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};

use scc::hash_map::Entry;
use scc::HashMap;
use shamir_collections::THasher;

use crate::common::admit::ACTIVE_WINDOW_NS;
use crate::common::credential::HolderProof;
use crate::common::crypto::{try_random_array, Ed25519Keypair};
use crate::common::handle::{
    ConnectionNonce, Generation, GenerationNonce, HandleDigest, SessionHandle, SessionIdentity,
};

use super::cell::{
    AdmissionPermit, ConnectionOwner, Detach, RestBinding, SessionFamilyCell, UserFamilies,
};
use super::error::FamilyError;
use super::reconnect::{
    build_reconnect_challenge_transcript, build_reconnect_proof_transcript, ReconnectChallenge,
    ReconnectRequest, RECONNECT_CHALLENGE_TTL_NS,
};
use super::snapshot::{
    FamilyGenerationSnapshot, FamilyLimits, GenerationUpdate, NewFamily, OpenedFamily,
    ReconnectOutcome, RotationOutcome,
};

struct NodeReservation<'a> {
    counter: &'a AtomicUsize,
    committed: bool,
}

impl NodeReservation<'_> {
    fn commit(mut self) {
        self.committed = true;
    }
}

impl Drop for NodeReservation<'_> {
    fn drop(&mut self) {
        if !self.committed {
            self.counter.fetch_sub(1, Ordering::AcqRel);
        }
    }
}

type ExpiryHook = Box<dyn Fn(&SessionIdentity) + Send + Sync>;

/// In-memory store of session families keyed by internal identity.
///
/// Lock order across the embedded maps is always
/// `by_user` → `families`/`by_handle`; the store never acquires `by_user`
/// while holding an entry guard on `families` or `by_handle`.
pub struct SessionFamilyStore {
    families: HashMap<SessionIdentity, Arc<SessionFamilyCell>, THasher>,
    by_handle: HashMap<HandleDigest, SessionIdentity, THasher>,
    by_user: HashMap<[u8; 16], UserFamilies, THasher>,
    family_count: AtomicUsize,
    limits: FamilyLimits,
    expiry_hook: OnceLock<ExpiryHook>,
}

impl core::fmt::Debug for SessionFamilyStore {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("SessionFamilyStore")
            .field("families", &"<REDACTED>")
            .field("by_handle", &"<REDACTED>")
            .field("by_user", &"<REDACTED>")
            .field("family_count", &self.family_count())
            .field("limits", &self.limits)
            .finish()
    }
}

impl Default for SessionFamilyStore {
    fn default() -> Self {
        Self::new()
    }
}

impl SessionFamilyStore {
    /// Create a store with the default family limits.
    pub fn new() -> Self {
        Self::with_limits(FamilyLimits::default())
    }

    /// Create a store with explicit family limits.
    pub fn with_limits(limits: FamilyLimits) -> Self {
        Self {
            families: HashMap::with_hasher(THasher::default()),
            by_handle: HashMap::with_hasher(THasher::default()),
            by_user: HashMap::with_hasher(THasher::default()),
            family_count: AtomicUsize::new(0),
            limits,
            expiry_hook: OnceLock::new(),
        }
    }

    /// The configured family limits.
    pub fn limits(&self) -> FamilyLimits {
        self.limits
    }

    /// Number of live families (atomic mirror; never `scc::len`).
    pub fn family_count(&self) -> usize {
        self.family_count.load(Ordering::Acquire)
    }

    /// Number of families owned by `user_id`.
    pub fn user_family_count(&self, user_id: &[u8; 16]) -> usize {
        self.by_user
            .read_sync(user_id, |_, slot| slot.ids.len())
            .unwrap_or(0)
    }

    /// Active admission count for `identity`.
    pub fn active_admissions(&self, identity: &SessionIdentity) -> usize {
        self.families
            .read_sync(identity, |_, cell| cell.active_admissions())
            .unwrap_or(0)
    }

    /// Snapshot for `handle` (stream or REST), rejecting stale/unknown handles.
    pub fn snapshot_for_handle(
        &self,
        handle: &SessionHandle,
    ) -> Option<Arc<FamilyGenerationSnapshot>> {
        let (_, snapshot) = self.lookup_any(handle).ok()?;
        Some(snapshot)
    }

    /// `hook` runs for every family that expires, after its connection has
    /// been told: it drops what is held for the session outside this store.
    /// The first hook installed stays.
    pub fn set_expiry_hook(&self, hook: impl Fn(&SessionIdentity) + Send + Sync + 'static) {
        let _ = self.expiry_hook.set(Box::new(hook));
    }

    /// End an expired family; `true` when it was still there.
    fn expire(&self, identity: &SessionIdentity) -> bool {
        let ended = self.end_family(identity);
        if let Some(hook) = self.expiry_hook.get().filter(|_| ended) {
            hook(identity);
        }
        ended
    }

    /// Drop the revoked and expired families of a user who is at the cap.
    fn prune_dead(&self, user_id: &[u8; 16], now_ns: u64) {
        if self.user_family_count(user_id) < self.limits.max_per_user {
            return;
        }
        let ids: Vec<SessionIdentity> = self
            .by_user
            .read_sync(user_id, |_, slot| slot.ids.iter().copied().collect())
            .unwrap_or_default();
        for identity in ids {
            let Some(cell) = self
                .families
                .read_sync(&identity, |_, cell| Arc::clone(cell))
            else {
                continue;
            };
            if cell.is_revoked() || cell.is_expired(&cell.load_snapshot(), now_ns, &self.limits) {
                self.expire(&identity);
            }
        }
    }

    /// The least recently active family of `ids` that has been idle for
    /// `ACTIVE_WINDOW_NS` (spec §7.4).
    fn idle_victim(&self, ids: &[SessionIdentity], now_ns: u64) -> Option<SessionIdentity> {
        ids.iter()
            .filter_map(|identity| {
                let cell = self
                    .families
                    .read_sync(identity, |_, cell| Arc::clone(cell))?;
                let last = cell.last_activity_ns();
                (cell.active_admissions() == 0 && now_ns.saturating_sub(last) >= ACTIVE_WINDOW_NS)
                    .then_some((last, *identity))
            })
            .min_by_key(|(last, _)| *last)
            .map(|(_, identity)| identity)
    }

    fn index_family(
        &self,
        identity: SessionIdentity,
        digest: HandleDigest,
        cell: &Arc<SessionFamilyCell>,
    ) -> Result<(), FamilyError> {
        if self
            .families
            .insert_sync(identity, Arc::clone(cell))
            .is_err()
        {
            return Err(FamilyError::Duplicate);
        }
        if self.by_handle.insert_sync(digest, identity).is_err() {
            self.families.remove_sync(&identity);
            return Err(FamilyError::Duplicate);
        }
        Ok(())
    }

    /// Open a brand-new session family with `Generation::INITIAL`.
    ///
    /// At the per-user cap an idle family is evicted; with every family
    /// active the login is refused with [`FamilyError::UserLimitReached`].
    /// An eviction happens only when the new family is in place, so a
    /// refused login evicts nothing and every evicted id is returned.
    pub fn open_family(&self, new: NewFamily, now_ns: u64) -> Result<OpenedFamily, FamilyError> {
        let identity = SessionIdentity::from_bytes(random_nonzero::<32>()?);
        let handle = SessionHandle::from_bytes(random_nonzero::<32>()?);
        let generation_nonce = GenerationNonce::from_bytes(random_nonzero::<32>()?);
        let connection_nonce = ConnectionNonce::from_bytes(random_nonzero::<32>()?);
        let handle_digest = handle.digest();

        let snapshot = FamilyGenerationSnapshot {
            internal_identity: identity,
            user_id: new.user_id,
            credential_id: new.credential_id.clone(),
            credential_epoch: new.credential_epoch,
            audience: new.audience.clone(),
            origin: new.origin.clone(),
            binding: new.binding.clone(),
            holder: new.holder.clone(),
            handle,
            handle_digest,
            generation: Generation::INITIAL,
            generation_nonce,
            connection_nonce,
            created_at_ns: now_ns,
        };
        let cell = Arc::new(SessionFamilyCell::new(snapshot, now_ns));
        self.prune_dead(&new.user_id, now_ns);

        let mut evicted = Vec::new();
        let mut displaced = None;
        match self.by_user.entry_sync(new.user_id) {
            Entry::Occupied(mut occupied) => {
                let victim = if occupied.get().ids.len() >= self.limits.max_per_user {
                    let ids = &occupied.get().ids;
                    Some(
                        self.idle_victim(ids, now_ns)
                            .ok_or(FamilyError::UserLimitReached)?,
                    )
                } else {
                    None
                };
                // A victim hands its node slot to the new family.
                let reservation = match victim {
                    Some(_) => None,
                    None => Some(self.reserve_node()?),
                };
                self.index_family(identity, handle_digest, &cell)?;
                if let Some(victim) = victim {
                    // Unindexed under the user's entry, which `revoke_family`
                    // takes first: nothing else can remove it meanwhile.
                    if let Some((_, gone)) = self.families.remove_sync(&victim) {
                        gone.revoke();
                        let digest = gone.load_snapshot().handle_digest;
                        self.by_handle.remove_if_sync(&digest, |id| *id == victim);
                        self.unindex_rest(victim, gone.swap_rest(None));
                        displaced = Some(gone);
                    }
                    occupied.get_mut().ids.retain(|id| *id != victim);
                    evicted.push(victim);
                }
                occupied.get_mut().ids.push(identity);
                if let Some(reservation) = reservation {
                    reservation.commit();
                }
            }
            Entry::Vacant(vacant) => {
                if self.limits.max_per_user == 0 {
                    return Err(FamilyError::UserLimitReached);
                }
                let reservation = self.reserve_node()?;
                self.index_family(identity, handle_digest, &cell)?;
                vacant.insert_entry(UserFamilies::new(identity));
                reservation.commit();
            }
        }
        // Told outside the user's entry: the owner is a foreign callback.
        if let Some(gone) = displaced {
            gone.end();
        }
        Ok(OpenedFamily {
            evicted,
            internal_identity: identity,
            handle,
            generation: Generation::INITIAL,
            generation_nonce,
        })
    }

    /// Register the connection serving `handle`. `on_detach` runs once a
    /// reconnect has moved the family to another connection, or the family has
    /// been ended. `false` when `handle` is no longer live.
    pub fn bind_connection(
        &self,
        handle: &SessionHandle,
        on_detach: impl Fn(Detach) + Send + Sync + 'static,
    ) -> bool {
        let Ok((_, cell, bound)) = self.lookup_generation(handle) else {
            return false;
        };
        cell.set_owner(Arc::new(ConnectionOwner {
            generation: bound.generation.as_u64(),
            on_detach: Box::new(on_detach),
        }));
        // A reconnect may have published between the lookup and the store.
        let live = cell.load_snapshot();
        if live.connection_nonce != bound.connection_nonce {
            cell.supersede_owners_before(live.generation.as_u64());
        }
        // So may the end of the family.
        if cell.is_ended() {
            cell.detach_ended();
        }
        true
    }

    /// Admit one concurrent request against the live generation of `handle`.
    /// Stream and REST handles of a family share the slots.
    pub fn admit(
        &self,
        handle: &SessionHandle,
        now_ns: u64,
    ) -> Result<AdmissionPermit, FamilyError> {
        let permit = self.admit_unproven(handle, now_ns)?;
        self.note_proven_activity(&permit, now_ns);
        Ok(permit)
    }

    /// [`Self::admit`] for a request whose proof is not checked yet: it takes a
    /// slot without counting as activity. After the proof, call
    /// [`Self::note_proven_activity`].
    pub fn admit_unproven(
        &self,
        handle: &SessionHandle,
        now_ns: u64,
    ) -> Result<AdmissionPermit, FamilyError> {
        let (cell, snapshot) = self.lookup_any(handle)?;
        cell.try_acquire(snapshot, &handle.digest(), now_ns, &self.limits)
    }

    /// Note user activity for `handle`, rejecting revoked/expired families.
    pub fn note_user_activity(
        &self,
        handle: &SessionHandle,
        now_ns: u64,
    ) -> Result<(), FamilyError> {
        let (_, cell, snapshot) = self.lookup_generation(handle)?;
        if cell.is_revoked() {
            return Err(FamilyError::Revoked);
        }
        if cell.is_expired(&snapshot, now_ns, &self.limits) {
            return Err(FamilyError::Expired);
        }
        cell.touch_activity(now_ns);
        Ok(())
    }

    /// Rotate the family behind `handle` to the next generation.
    ///
    /// Rotation never touches activity timestamps and never changes
    /// `created_at_ns` or the connection nonce.
    pub fn rotate(
        &self,
        handle: &SessionHandle,
        now_ns: u64,
    ) -> Result<RotationOutcome, FamilyError> {
        let (identity, cell, current) = self.lookup_generation(handle)?;
        if cell.is_revoked() {
            return Err(FamilyError::Revoked);
        }
        if cell.is_expired(&current, now_ns, &self.limits) {
            return Err(FamilyError::Expired);
        }
        let next = current
            .generation
            .next()
            .ok_or(FamilyError::RotationConflict)?;
        let new_handle = SessionHandle::from_bytes(random_nonzero::<32>()?);
        let new_digest = new_handle.digest();
        let new_generation_nonce = GenerationNonce::from_bytes(random_nonzero::<32>()?);
        let new_snapshot = Arc::new(current.successor(GenerationUpdate {
            handle: new_handle,
            handle_digest: new_digest,
            generation: next,
            generation_nonce: new_generation_nonce,
            connection_nonce: current.connection_nonce,
            binding: current.binding.clone(),
            origin: current.origin.clone(),
        }));
        self.publish_generation(identity, &cell, &current, new_digest, new_snapshot)?;
        Ok(RotationOutcome {
            internal_identity: identity,
            handle: new_handle,
            generation: next,
            generation_nonce: new_generation_nonce,
        })
    }

    /// Revoke the family identified by `internal_identity`.
    ///
    /// Returns `true` when a family was actually removed; a second call
    /// returns `false` and never underflows the counters.
    pub fn revoke_family(&self, identity: &SessionIdentity) -> bool {
        let Some(cell) = self
            .families
            .read_sync(identity, |_, cell| Arc::clone(cell))
        else {
            return false;
        };
        cell.revoke();
        let snapshot = cell.load_snapshot();
        let digest = snapshot.handle_digest;
        let user_id = snapshot.user_id;
        let _ = self.by_user.remove_if_sync(&user_id, |slot| {
            slot.ids.retain(|id| id != identity);
            slot.ids.is_empty()
        });
        let _ = self
            .by_handle
            .remove_if_sync(&digest, |id| *id == *identity);
        self.unindex_rest(*identity, cell.swap_rest(None));
        let removed = self.families.remove_if_sync(identity, |_| true).is_some();
        if removed {
            self.family_count.fetch_sub(1, Ordering::AcqRel);
        }
        removed
    }

    /// Revoke the family on logout, kick or revocation and tell its connection
    /// to stop.
    /// The connection is told first, so a request that finds the family
    /// revoked also finds that signal.
    pub fn end_family(&self, identity: &SessionIdentity) -> bool {
        if let Some(cell) = self
            .families
            .read_sync(identity, |_, cell| Arc::clone(cell))
        {
            cell.end();
        }
        self.revoke_family(identity)
    }

    /// Every family of `user_id`, connected or not.
    pub fn family_ids_of_user(&self, user_id: &[u8; 16]) -> Vec<SessionIdentity> {
        self.by_user
            .read_sync(user_id, |_, slot| slot.ids.iter().copied().collect())
            .unwrap_or_default()
    }

    /// The live generation of the family `identity`; `None` once it is gone.
    pub fn snapshot_of(&self, identity: &SessionIdentity) -> Option<Arc<FamilyGenerationSnapshot>> {
        self.families
            .read_sync(identity, |_, cell| cell.load_snapshot())
    }

    /// Revoke the family behind `handle`; returns `true` when removed.
    pub fn revoke_by_handle(&self, handle: &SessionHandle) -> bool {
        let digest = handle.digest();
        let Some(identity) = self.by_handle.read_sync(&digest, |_, id| *id) else {
            return false;
        };
        self.revoke_family(&identity)
    }

    /// Revoke every family owned by `user_id`; returns the removed count.
    pub fn revoke_by_user(&self, user_id: &[u8; 16]) -> usize {
        let mut revoked = 0;
        for identity in self.family_ids_of_user(user_id) {
            if self.revoke_family(&identity) {
                revoked += 1;
            }
        }
        revoked
    }

    /// End revoked and expired families and tell their connections; returns
    /// the removed count.
    pub fn gc_expired(&self, now_ns: u64) -> usize {
        let mut victims = Vec::new();
        self.families.iter_sync(|identity, cell| {
            let snapshot = cell.load_snapshot();
            if cell.is_revoked() || cell.is_expired(&snapshot, now_ns, &self.limits) {
                victims.push(*identity);
            }
            true
        });
        let mut removed = 0;
        for identity in victims {
            if self.expire(&identity) {
                removed += 1;
            }
        }
        removed
    }

    /// Issue a reconnect challenge bound to the live generation of `request.handle`.
    ///
    /// Requires the same audience and the same binding mode as the live
    /// generation; new exporters/listeners/origins are allowed. The signed
    /// identity version is the server's `identity_version`, never the
    /// client's claim.
    pub fn begin_reconnect(
        &self,
        request: &ReconnectRequest,
        identity: &Ed25519Keypair,
        identity_version: u64,
        now_ns: u64,
    ) -> Result<ReconnectChallenge, FamilyError> {
        if request.client_nonce.iter().all(|&b| b == 0) {
            return Err(FamilyError::ProofRejected);
        }
        let (_family_identity, cell, current) = self.lookup_generation(&request.handle)?;
        if cell.is_revoked() {
            return Err(FamilyError::Revoked);
        }
        if cell.is_expired(&current, now_ns, &self.limits) {
            return Err(FamilyError::Expired);
        }
        if request.audience != current.audience {
            return Err(FamilyError::ProofRejected);
        }
        if request.binding.binding_mode != current.binding.binding_mode {
            return Err(FamilyError::ProofRejected);
        }
        if request.origin != current.origin {
            return Err(FamilyError::ProofRejected);
        }

        let server_nonce = random_nonzero::<32>()?;
        let new_connection_nonce = random_nonzero::<32>()?;
        let expires_at_ns = now_ns.saturating_add(RECONNECT_CHALLENGE_TTL_NS);
        let mut challenge = ReconnectChallenge {
            handle_digest: current.handle_digest,
            generation: current.generation.as_u64(),
            generation_nonce: *current.generation_nonce.as_bytes(),
            client_nonce: request.client_nonce,
            server_nonce,
            new_connection_nonce,
            audience: request.audience.clone(),
            origin: request.origin.clone(),
            binding: request.binding.clone(),
            server_identity_key: identity.public_bytes(),
            server_identity_version: identity_version,
            expires_at_ns,
            challenge_sig: [0u8; 64],
        };
        let transcript = build_reconnect_challenge_transcript(&challenge);
        challenge.challenge_sig = identity.sign(&transcript);
        Ok(challenge)
    }

    /// Complete a reconnect: verify the holder proof and publish the next generation.
    ///
    /// Exactly one caller wins the CAS; every other caller fails with
    /// [`FamilyError::StaleGeneration`] or [`FamilyError::UnknownHandle`]
    /// (the old handle index is removed by the winner).
    pub fn complete_reconnect(
        &self,
        challenge: &ReconnectChallenge,
        holder_proof: &HolderProof,
        now_ns: u64,
    ) -> Result<ReconnectOutcome, FamilyError> {
        if now_ns > challenge.expires_at_ns {
            return Err(FamilyError::Expired);
        }
        let (identity, cell) = self.lookup_by_digest(&challenge.handle_digest)?;
        let snapshot = cell.load_snapshot();
        if snapshot.handle_digest != challenge.handle_digest {
            return Err(FamilyError::StaleGeneration);
        }
        if snapshot.generation.as_u64() != challenge.generation {
            return Err(FamilyError::StaleGeneration);
        }
        if snapshot.generation_nonce.as_bytes() != &challenge.generation_nonce {
            return Err(FamilyError::StaleGeneration);
        }
        if cell.is_revoked() {
            return Err(FamilyError::Revoked);
        }
        if cell.is_expired(&snapshot, now_ns, &self.limits) {
            return Err(FamilyError::Expired);
        }
        if challenge.audience != snapshot.audience {
            return Err(FamilyError::ProofRejected);
        }
        if challenge.binding.binding_mode != snapshot.binding.binding_mode {
            return Err(FamilyError::ProofRejected);
        }
        if challenge.origin != snapshot.origin {
            return Err(FamilyError::ProofRejected);
        }
        let challenge_transcript = build_reconnect_challenge_transcript(challenge);
        let proof_transcript = build_reconnect_proof_transcript(&challenge_transcript);
        if !snapshot.holder.verify(&proof_transcript, holder_proof) {
            return Err(FamilyError::ProofRejected);
        }

        let next = snapshot
            .generation
            .next()
            .ok_or(FamilyError::RotationConflict)?;
        let new_handle = SessionHandle::from_bytes(random_nonzero::<32>()?);
        let new_digest = new_handle.digest();
        let new_generation_nonce = GenerationNonce::from_bytes(random_nonzero::<32>()?);
        let new_connection_nonce = ConnectionNonce::from_bytes(challenge.new_connection_nonce);
        let new_snapshot = Arc::new(snapshot.successor(GenerationUpdate {
            handle: new_handle,
            handle_digest: new_digest,
            generation: next,
            generation_nonce: new_generation_nonce,
            connection_nonce: new_connection_nonce,
            binding: challenge.binding.clone(),
            origin: challenge.origin.clone(),
        }));
        self.publish_generation(identity, &cell, &snapshot, new_digest, new_snapshot)?;
        cell.supersede_owners_before(next.as_u64());
        Ok(ReconnectOutcome {
            internal_identity: identity,
            handle: new_handle,
            generation: next,
            generation_nonce: new_generation_nonce,
            connection_nonce: new_connection_nonce,
        })
    }

    pub(super) fn unindex_rest(&self, identity: SessionIdentity, rest: Option<Arc<RestBinding>>) {
        if let Some(rest) = rest {
            self.by_handle
                .remove_if_sync(&rest.snapshot.handle_digest, |id| *id == identity);
        }
    }

    pub(super) fn cell(&self, identity: &SessionIdentity) -> Option<Arc<SessionFamilyCell>> {
        self.families
            .read_sync(identity, |_, cell| Arc::clone(cell))
    }

    pub(super) fn index_handle(&self, digest: HandleDigest, identity: SessionIdentity) -> bool {
        self.by_handle.insert_sync(digest, identity).is_ok()
    }

    pub(super) fn unindex_handle(&self, digest: &HandleDigest, identity: SessionIdentity) {
        self.by_handle.remove_if_sync(digest, |id| *id == identity);
    }

    #[cfg(feature = "test-util")]
    pub(super) fn for_each_cell(&self, mut visit: impl FnMut(&SessionFamilyCell)) {
        self.families.iter_sync(|_, cell| {
            visit(cell);
            true
        });
    }

    fn lookup_any(
        &self,
        handle: &SessionHandle,
    ) -> Result<(Arc<SessionFamilyCell>, Arc<FamilyGenerationSnapshot>), FamilyError> {
        let digest = handle.digest();
        let (_, cell) = self.lookup_by_digest(&digest)?;
        let snapshot = cell
            .snapshot_for_digest(&digest)
            .ok_or(FamilyError::UnknownHandle)?;
        Ok((cell, snapshot))
    }

    /// The stream generation behind `handle`; a REST handle never matches.
    fn lookup_generation(
        &self,
        handle: &SessionHandle,
    ) -> Result<
        (
            SessionIdentity,
            Arc<SessionFamilyCell>,
            Arc<FamilyGenerationSnapshot>,
        ),
        FamilyError,
    > {
        let (identity, cell) = self.lookup_by_digest(&handle.digest())?;
        let snapshot = cell.load_snapshot();
        if snapshot.handle_digest != handle.digest() {
            return Err(FamilyError::UnknownHandle);
        }
        Ok((identity, cell, snapshot))
    }

    fn lookup_by_digest(
        &self,
        digest: &HandleDigest,
    ) -> Result<(SessionIdentity, Arc<SessionFamilyCell>), FamilyError> {
        let Some(identity) = self.by_handle.read_sync(digest, |_, id| *id) else {
            return Err(FamilyError::UnknownHandle);
        };
        let Some(cell) = self
            .families
            .read_sync(&identity, |_, cell| Arc::clone(cell))
        else {
            self.by_handle.remove_if_sync(digest, |id| *id == identity);
            return Err(FamilyError::UnknownHandle);
        };
        Ok((identity, cell))
    }

    fn reserve_node(&self) -> Result<NodeReservation<'_>, FamilyError> {
        self.family_count
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| {
                if n < self.limits.max_per_node {
                    Some(n + 1)
                } else {
                    None
                }
            })
            .map_err(|_| FamilyError::NodeLimitReached)?;
        Ok(NodeReservation {
            counter: &self.family_count,
            committed: false,
        })
    }

    fn publish_generation(
        &self,
        identity: SessionIdentity,
        cell: &SessionFamilyCell,
        expect: &Arc<FamilyGenerationSnapshot>,
        new_digest: HandleDigest,
        new_snapshot: Arc<FamilyGenerationSnapshot>,
    ) -> Result<(), FamilyError> {
        if self.by_handle.insert_sync(new_digest, identity).is_err() {
            return Err(FamilyError::RotationConflict);
        }
        if !cell.compare_generation(expect, Arc::clone(&new_snapshot)) {
            self.by_handle
                .remove_if_sync(&new_digest, |id| *id == identity);
            return Err(FamilyError::StaleGeneration);
        }
        self.by_handle
            .remove_if_sync(&expect.handle_digest, |id| *id == identity);
        // A REST session belongs to the generation it was opened against.
        self.unindex_rest(
            identity,
            cell.drop_rest_before(new_snapshot.generation.as_u64()),
        );
        if cell.is_revoked() {
            self.by_handle
                .remove_if_sync(&new_digest, |id| *id == identity);
            return Err(FamilyError::Revoked);
        }
        Ok(())
    }
}

pub(super) fn random_nonzero<const N: usize>() -> Result<[u8; N], FamilyError> {
    for _ in 0..2 {
        let bytes = try_random_array::<N>().map_err(|_| FamilyError::Entropy)?;
        if bytes.iter().any(|&b| b != 0) {
            return Ok(bytes);
        }
    }
    Err(FamilyError::Entropy)
}
