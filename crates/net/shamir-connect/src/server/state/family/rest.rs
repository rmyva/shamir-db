//! The REST session of a family: a second handle under a `rest:<authority>`
//! audience that shares the family's admission slots, login time and
//! revocation, and dies with the generation it was opened against.

use std::sync::Arc;

use crate::common::handle::{GenerationNonce, SessionHandle, SessionIdentity};

use super::cell::{AdmissionPermit, RestBinding};
use super::error::FamilyError;
use super::snapshot::{FamilyGenerationSnapshot, RestSessionGrant};
use super::store::{random_nonzero, SessionFamilyStore};

impl SessionFamilyStore {
    /// Open the REST session of a live family, replacing an earlier one.
    pub fn open_rest_session(
        &self,
        identity: &SessionIdentity,
        audience: &str,
        now_ns: u64,
        query_version_min: u8,
        query_version_max: u8,
    ) -> Result<RestSessionGrant, FamilyError> {
        let cell = self.cell(identity).ok_or(FamilyError::UnknownHandle)?;
        if cell.is_revoked() {
            return Err(FamilyError::Revoked);
        }
        let primary = cell.load_snapshot();
        if cell.is_expired(&primary, now_ns, &self.limits()) {
            return Err(FamilyError::Expired);
        }
        let handle = SessionHandle::from_bytes(random_nonzero::<32>()?);
        let generation_nonce = GenerationNonce::from_bytes(random_nonzero::<32>()?);
        let mut snapshot = FamilyGenerationSnapshot::clone(&primary);
        snapshot.audience = audience.to_owned();
        snapshot.handle = handle;
        snapshot.handle_digest = handle.digest();
        snapshot.generation_nonce = generation_nonce;
        let digest = snapshot.handle_digest;
        if !self.index_handle(digest, *identity) {
            return Err(FamilyError::RotationConflict);
        }
        let previous = cell.swap_rest(Some(Arc::new(RestBinding {
            family_generation: primary.generation.as_u64(),
            snapshot: Arc::new(snapshot),
        })));
        self.unindex_rest(*identity, previous);
        // A concurrent revocation may have missed the handle indexed above.
        if cell.is_revoked() {
            self.unindex_rest(*identity, cell.swap_rest(None));
            self.unindex_handle(&digest, *identity);
            return Err(FamilyError::Revoked);
        }
        cell.touch_activity(now_ns);
        Ok(RestSessionGrant {
            handle,
            generation: primary.generation,
            generation_nonce,
            created_at_ns: primary.created_at_ns,
            query_version_min,
            query_version_max,
        })
    }

    /// The REST session of a live family's current generation.
    pub fn rest_snapshot(
        &self,
        identity: &SessionIdentity,
        now_ns: u64,
    ) -> Option<Arc<FamilyGenerationSnapshot>> {
        let cell = self.cell(identity)?;
        let snapshot = cell.rest_snapshot()?;
        (!cell.is_revoked() && !cell.is_expired(&snapshot, now_ns, &self.limits()))
            .then_some(snapshot)
    }

    /// Whether the generation `permit` was admitted against is still live.
    pub fn is_live(&self, permit: &AdmissionPermit, now_ns: u64) -> bool {
        self.cell(&permit.internal_identity()).is_some_and(|cell| {
            !cell.is_revoked()
                && cell.is_current(permit.snapshot_arc())
                && !cell.is_expired(permit.snapshot(), now_ns, &self.limits())
        })
    }

    /// Count the request holding `permit` as activity, once it is proven.
    pub fn note_proven_activity(&self, permit: &AdmissionPermit, now_ns: u64) {
        if let Some(cell) = self.cell(&permit.internal_identity()) {
            cell.touch_activity(now_ns);
        }
    }

    /// Test seam: make every family look idle `by_ns` longer.
    #[cfg(feature = "test-util")]
    #[doc(hidden)]
    pub fn backdate_activity(&self, by_ns: u64) {
        self.for_each_cell(|cell| cell.backdate_activity(by_ns));
    }

    /// Test seam: read one family's last activity timestamp.
    #[cfg(feature = "test-util")]
    #[doc(hidden)]
    pub fn last_activity_ns(&self, identity: &SessionIdentity) -> Option<u64> {
        self.cell(identity).map(|cell| cell.last_activity_ns())
    }

    /// Whether a family with `identity` exists.
    pub fn has_family(&self, identity: &SessionIdentity) -> bool {
        self.cell(identity).is_some()
    }
}
