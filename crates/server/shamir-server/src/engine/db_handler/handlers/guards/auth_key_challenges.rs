//! Server-local single-use enrollment challenges for authentication-key
//! administration. Process-local only: a challenge is bound to this server
//! instance and dies with it.

use core::fmt;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};

use shamir_collections::THasher;
use shamir_connect::common::crypto::try_random_array;
use shamir_connect::common::time::ns;
use shamir_connect::server::rotation::ServerIdentityState;
use shamir_query_types::auth::auth_key::AuthKeyAlgorithm;

/// Challenge time-to-live.
pub(crate) const ENROLLMENT_CHALLENGE_TTL_NS: u64 = 60 * ns::SECOND;
/// Cap on concurrently pending challenges (unexpired + unconsumed).
pub(crate) const MAX_PENDING_ENROLLMENT_CHALLENGES: usize = 256;
/// Share of that cap one requesting user may hold.
pub(crate) const MAX_PENDING_ENROLLMENT_CHALLENGES_PER_USER: usize = 4;

/// Inputs for issuing one enrollment challenge.
pub(crate) struct IssueEnrollment {
    pub target_user_id: [u8; 16],
    pub target_username: String,
    pub algorithm: AuthKeyAlgorithm,
    pub fingerprint: String,
    pub label: String,
    pub approving_session: [u8; 32],
    /// User of the approving session; the per-user cap counts against it.
    pub approving_user_id: [u8; 16],
    pub credential_epoch: u64,
}

/// One issued challenge as seen by the caller. The nonce is covered by the
/// enrollment transcript the client signs; never logged.
pub(crate) struct IssuedEnrollment {
    pub challenge_id: String,
    pub nonce: [u8; 32],
    pub expires_at_ns: u64,
}

/// Why an enrollment-challenge operation was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ChallengeError {
    /// The pending-challenge cap is reached.
    Capacity,
    /// The requesting user's share of the cap is reached.
    UserCapacity,
    /// Entropy source unavailable.
    Entropy,
    /// The challenge existed but is past its expiry (consumed either way).
    Expired,
    /// Unknown challenge id, or already consumed.
    UnknownOrUsed,
    /// This server instance has no identity binding (entropy at boot).
    ServerUnbound,
}

/// One pending enrollment record. `Debug` redacts the nonce.
#[derive(PartialEq, Eq)]
pub(crate) struct PendingEnrollment {
    pub nonce: [u8; 32],
    pub target_user_id: [u8; 16],
    pub target_username: String,
    pub algorithm: AuthKeyAlgorithm,
    pub fingerprint: String,
    pub label: String,
    pub approving_session: [u8; 32],
    pub approving_user_id: [u8; 16],
    pub credential_epoch: u64,
    pub server_binding: [u8; 32],
    pub expires_at_ns: u64,
}

impl fmt::Debug for PendingEnrollment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PendingEnrollment")
            .field("nonce", &"<REDACTED:32>")
            .field("target_user_id", &"<REDACTED:16>")
            .field("target_username", &self.target_username)
            .field("algorithm", &self.algorithm)
            .field("fingerprint", &self.fingerprint)
            .field("label", &self.label)
            .field("approving_session", &"<REDACTED:32>")
            .field("approving_user_id", &"<REDACTED:16>")
            .field("credential_epoch", &self.credential_epoch)
            .field("server_binding", &"<REDACTED:32>")
            .field("expires_at_ns", &self.expires_at_ns)
            .finish()
    }
}

/// Single-use challenge store. Occupancy is mirrored in an atomic so the
/// cap is enforced without ever calling `scc::len()`.
pub(crate) struct AuthKeyEnrollmentChallenges {
    nonces: scc::HashMap<String, PendingEnrollment, THasher>,
    occupancy: AtomicUsize,
    /// Pending challenges per requesting user id.
    per_user: scc::HashMap<[u8; 16], usize, THasher>,
    /// Identity keys an enrollment signature may name; set at boot.
    identity: OnceLock<Arc<ServerIdentityState>>,
    /// Identity binding minted once at construction; a challenge is only
    /// consumable on the instance that issued it.
    instance: Option<[u8; 32]>,
}

impl fmt::Debug for AuthKeyEnrollmentChallenges {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AuthKeyEnrollmentChallenges")
            .field("nonces", &"<REDACTED>")
            .field("occupancy", &self.occupancy())
            .field("instance", &"<REDACTED>")
            .finish()
    }
}

impl AuthKeyEnrollmentChallenges {
    pub(crate) fn new() -> Self {
        Self {
            nonces: scc::HashMap::with_hasher(THasher::default()),
            occupancy: AtomicUsize::new(0),
            per_user: scc::HashMap::with_hasher(THasher::default()),
            identity: OnceLock::new(),
            instance: try_random_array::<32>().ok(),
        }
    }

    /// Instance binding minted at construction; `None` disables issuing.
    pub(crate) fn instance_binding(&self) -> Option<[u8; 32]> {
        self.instance
    }

    /// Install the server identity; the first call wins.
    pub(crate) fn bind_server_identity(&self, identity: Arc<ServerIdentityState>) {
        let _ = self.identity.set(identity);
    }

    /// `None` outside a booted server: enrollment cannot be completed.
    pub(crate) fn server_identity(&self) -> Option<&ServerIdentityState> {
        self.identity.get().map(Arc::as_ref)
    }

    /// Take one slot of `user`'s share.
    fn reserve_user_slot(&self, user: [u8; 16]) -> bool {
        let mut held = self.per_user.entry_sync(user).or_insert(0);
        if *held >= MAX_PENDING_ENROLLMENT_CHALLENGES_PER_USER {
            return false;
        }
        *held += 1;
        true
    }

    /// Return the global and per-user slots of one pending challenge.
    fn release_slot(&self, user: &[u8; 16]) {
        self.occupancy.fetch_sub(1, Ordering::AcqRel);
        if let Some(mut held) = self.per_user.get_sync(user) {
            *held = held.saturating_sub(1);
        }
        self.per_user.remove_if_sync(user, |held| *held == 0);
    }

    fn occupancy(&self) -> usize {
        self.occupancy.load(Ordering::Acquire)
    }

    /// Drop every expired entry; returns how many were removed.
    fn prune_expired(&self, now_ns: u64) -> usize {
        let mut expired: Vec<String> = Vec::new();
        self.nonces.iter_sync(|key, record| {
            if now_ns > record.expires_at_ns {
                expired.push(key.clone());
            }
            true
        });
        let mut removed = 0;
        for key in expired {
            if let Some((_, record)) = self.nonces.remove_sync(&key) {
                self.release_slot(&record.approving_user_id);
                removed += 1;
            }
        }
        removed
    }

    /// Issue a fresh single-use challenge bound to this server instance.
    pub(crate) fn issue(
        &self,
        request: IssueEnrollment,
        now_ns: u64,
    ) -> Result<IssuedEnrollment, ChallengeError> {
        let binding = self.instance.ok_or(ChallengeError::ServerUnbound)?;
        self.prune_expired(now_ns);
        // Reserve a slot before minting so concurrent issuers cannot exceed
        // the cap (fetch_add decides the winner; losers roll back).
        if self.occupancy.fetch_add(1, Ordering::AcqRel) >= MAX_PENDING_ENROLLMENT_CHALLENGES {
            self.occupancy.fetch_sub(1, Ordering::AcqRel);
            return Err(ChallengeError::Capacity);
        }
        let user = request.approving_user_id;
        if !self.reserve_user_slot(user) {
            self.occupancy.fetch_sub(1, Ordering::AcqRel);
            return Err(ChallengeError::UserCapacity);
        }
        let id_bytes: [u8; 16] = match try_random_array() {
            Ok(bytes) => bytes,
            Err(_) => {
                self.release_slot(&user);
                return Err(ChallengeError::Entropy);
            }
        };
        let nonce: [u8; 32] = match try_random_array() {
            Ok(bytes) => bytes,
            Err(_) => {
                self.release_slot(&user);
                return Err(ChallengeError::Entropy);
            }
        };
        let challenge_id = hex::encode(id_bytes);
        let expires_at_ns = now_ns.saturating_add(ENROLLMENT_CHALLENGE_TTL_NS);
        let record = PendingEnrollment {
            nonce,
            target_user_id: request.target_user_id,
            target_username: request.target_username,
            algorithm: request.algorithm,
            fingerprint: request.fingerprint,
            label: request.label,
            approving_session: request.approving_session,
            approving_user_id: user,
            credential_epoch: request.credential_epoch,
            server_binding: binding,
            expires_at_ns,
        };
        if self
            .nonces
            .insert_sync(challenge_id.clone(), record)
            .is_err()
        {
            // 16 random bytes colliding with a live id: statistically
            // impossible; refuse instead of overwriting.
            self.release_slot(&user);
            return Err(ChallengeError::Capacity);
        }
        Ok(IssuedEnrollment {
            challenge_id,
            nonce,
            expires_at_ns,
        })
    }

    /// Atomically consume a challenge. The entry is removed either way;
    /// `Expired` means it existed and was consumed but is past its window.
    pub(crate) fn consume(
        &self,
        challenge_id: &str,
        now_ns: u64,
    ) -> Result<PendingEnrollment, ChallengeError> {
        let key = challenge_id.to_owned();
        let Some((_, record)) = self.nonces.remove_sync(&key) else {
            return Err(ChallengeError::UnknownOrUsed);
        };
        self.release_slot(&record.approving_user_id);
        if now_ns > record.expires_at_ns {
            return Err(ChallengeError::Expired);
        }
        Ok(record)
    }
}
