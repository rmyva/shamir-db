//! REST session verification over the shared session-family store, the
//! family's session row, the one-use nonce store and the live user directory.

use std::sync::Arc;

use shamir_connect::common::handle::SessionHandle;
use shamir_connect::server::family::cell::AdmissionPermit;
use shamir_connect::server::family::error::FamilyError;
use shamir_connect::server::family::snapshot::FamilyGenerationSnapshot;
use shamir_connect::server::family::store::SessionFamilyStore;
use shamir_connect::server::rest_nonce::store::{NonceClaim, RestNonceStore};
use shamir_connect::server::rest_nonce::transcript::{
    build_rest_request_proof_transcript, RestRequestProofFields,
};
use shamir_connect::server::session::{Session, SessionStore};
use shamir_query_types::auth::auth_key::AuthKeyAlgorithm;
use shamir_sync::connection::RequestBudget;
use shamir_transport_http::{
    RestHeld, RestPendingRequest, RestRequestHead, RestSessionVerifier, RestVerifyError,
    VerifiedRestSession,
};

use crate::user_directory::FjallUserDirectory;

/// What a REST request is checked against. Never logs handles, nonces or
/// proofs.
struct Stores {
    families: Arc<SessionFamilyStore>,
    nonces: Arc<RestNonceStore>,
    sessions: Arc<SessionStore>,
    user_dir: Arc<FjallUserDirectory>,
}

impl Stores {
    /// The family's session row, while its control connection is open and the
    /// account and credential it logged in with still stand. Not activity.
    fn live_session(
        &self,
        family: &FamilyGenerationSnapshot,
    ) -> Result<Arc<Session>, RestVerifyError> {
        let session = self
            .sessions
            .peek(family.internal_identity.as_bytes())
            .ok_or(RestVerifyError::Unauthorized)?;
        let state = self
            .user_dir
            .state_by_user_id(&family.user_id)
            .ok_or(RestVerifyError::Unauthorized)?;
        let invalid_before = self
            .user_dir
            .tickets_invalid_before_ns_by_user_id(&family.user_id);
        if state.disabled
            || state.credentials_quarantined
            || state.credential_epoch != family.credential_epoch
            || !session.is_valid_for_user(invalid_before)
        {
            return Err(RestVerifyError::Unauthorized);
        }
        if family.credential_id.is_empty() {
            // Password (SCRAM) family: password login must not be disabled.
            if state.password_login_disabled {
                return Err(RestVerifyError::Unauthorized);
            }
        } else {
            // Key family: the named key credential must be active, on the
            // current epoch, and Ed25519.
            let Ok(Some(record)) = self
                .user_dir
                .lookup_auth_key(&family.user_id, &family.credential_id)
            else {
                return Err(RestVerifyError::Unauthorized);
            };
            if !(record.is_active()
                && record.credential_version == state.credential_epoch
                && record.algorithm == AuthKeyAlgorithm::Ed25519)
            {
                return Err(RestVerifyError::Unauthorized);
            }
        }
        Ok(session)
    }
}

/// Verifies REST requests of one listener.
pub(in crate::engine::server::server_launcher) struct RestSessionVerifierImpl {
    stores: Arc<Stores>,
    /// The process-wide request-body budget: HTTP charges the same bytes
    /// (and the same per-account share) as the stream transports (CR #2597).
    request_budget: RequestBudget,
    authority: String,
    audience: String,
}

impl RestSessionVerifierImpl {
    /// Build a verifier over the shared stores for one REST listener.
    pub(in crate::engine::server::server_launcher) fn new(
        families: Arc<SessionFamilyStore>,
        nonces: Arc<RestNonceStore>,
        sessions: Arc<SessionStore>,
        user_dir: Arc<FjallUserDirectory>,
        authority: String,
        audience: String,
    ) -> Self {
        Self {
            stores: Arc::new(Stores {
                families,
                nonces,
                sessions,
                user_dir,
            }),
            request_budget: RequestBudget::default(),
            authority,
            audience,
        }
    }
}

impl RestSessionVerifier for RestSessionVerifierImpl {
    fn admit(
        &self,
        head: RestRequestHead,
        now_ns: u64,
    ) -> Result<Box<dyn RestPendingRequest>, RestVerifyError> {
        // The request must target this listener.
        if head.audience != self.audience || head.authority != self.authority {
            return Err(RestVerifyError::Unauthorized);
        }
        // A stream handle names another audience and stops here.
        let family = self
            .stores
            .families
            .snapshot_for_handle(&head.handle)
            .filter(|family| family.audience == self.audience)
            .ok_or(RestVerifyError::Unauthorized)?;
        self.stores.live_session(&family)?;
        // Nothing is proven yet: no activity, no request budget. The nonce
        // comes first, so only its holder can occupy one of the family's
        // in-flight slots.
        let claim = self
            .stores
            .nonces
            .claim(&family, &head.nonce, &self.audience, now_ns)
            .map_err(|_| RestVerifyError::Unauthorized)?;
        let permit = self
            .stores
            .families
            .admit_unproven(&head.handle, now_ns)
            .map_err(|error| match error {
                FamilyError::AdmissionLimitReached => RestVerifyError::Capacity,
                _ => RestVerifyError::Unauthorized,
            })?;
        Ok(Box::new(Pending {
            stores: Arc::clone(&self.stores),
            head,
            permit,
            claim,
        }))
    }

    fn admit_body(&self, handle: &SessionHandle, body_len: usize) -> Option<RestHeld> {
        let user_id = self
            .stores
            .families
            .snapshot_for_handle(handle)
            .map(|family| family.user_id)?;
        match self.request_budget.try_admit_for(user_id, body_len) {
            Ok(Some(admitted)) => Some(Box::new(admitted) as RestHeld),
            // Small uncharged body: accepted without a reservation.
            Ok(None) => Some(Box::new(())),
            Err(_) => None,
        }
    }
}

/// An admitted request: its family slot and claimed nonce.
struct Pending {
    stores: Arc<Stores>,
    head: RestRequestHead,
    permit: AdmissionPermit,
    claim: NonceClaim,
}

impl RestPendingRequest for Pending {
    fn verify(
        self: Box<Self>,
        body_sha256: [u8; 32],
        now_ns: u64,
    ) -> Result<VerifiedRestSession, RestVerifyError> {
        let Pending {
            stores,
            head,
            permit,
            claim,
        } = *self;
        let family = permit.snapshot();
        let fields = RestRequestProofFields {
            handle_digest: family.handle_digest,
            generation: family.generation.as_u64(),
            generation_nonce: *family.generation_nonce.as_bytes(),
            request_nonce: *head.nonce.as_bytes(),
            audience: head.audience,
            authority: head.authority,
            method: head.method,
            path: head.path,
            content_type: head.content_type,
            request_id: head.request_id,
            body_sha256,
        };
        // A failed proof does not burn the nonce: the claim is dropped.
        let transcript = build_rest_request_proof_transcript(&fields);
        if !family.holder.verify(&transcript, &head.proof) {
            return Err(RestVerifyError::Unauthorized);
        }
        // The body may have been long in arriving.
        let session = stores.live_session(family)?;
        // The family's request rate, shared with its stream connections. A
        // refused request keeps its nonce.
        if session.check_post_auth_rate_limit(now_ns).is_some() {
            return Err(RestVerifyError::RateLimited);
        }
        claim
            .consume(now_ns)
            .map_err(|_| RestVerifyError::Unauthorized)?;
        if !stores.families.is_live(&permit, now_ns) {
            return Err(RestVerifyError::Unauthorized);
        }
        stores.families.note_proven_activity(&permit, now_ns);
        session.touch_at(now_ns);
        Ok(VerifiedRestSession {
            session,
            admission: permit,
        })
    }
}
