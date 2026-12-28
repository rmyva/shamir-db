//! The control-connection side of the REST session: opening it for the
//! configured authority and issuing its one-use nonces.

use std::sync::Arc;

use shamir_connect::common::handle::SessionIdentity;
use shamir_connect::common::time::UnixNanos;
use shamir_connect::server::family::snapshot::SESSION_ABSOLUTE_TTL_NS;
use shamir_connect::server::family::store::SessionFamilyStore;
use shamir_connect::server::rest_nonce::layout::MAX_OUTSTANDING_REST_NONCES;
use shamir_connect::server::rest_nonce::store::{RestNonceError, RestNonceStore};
use shamir_connect::server::session::Session;
use shamir_query_types::wire::{DbRequest, DbResponse};

use crate::db_handler::{db_error_response, ShamirDbHandler};

/// Server side of the REST session requests of one REST listener.
pub(crate) struct RestControl {
    families: Arc<SessionFamilyStore>,
    nonces: Arc<RestNonceStore>,
    authority: String,
    audience: String,
    certificate_sha256: [u8; 32],
    query_version_min: u8,
    query_version_max: u8,
}

impl RestControl {
    /// Build the control side for the listener answering `authority`.
    pub(in crate::engine::server::server_launcher) fn new(
        families: Arc<SessionFamilyStore>,
        nonces: Arc<RestNonceStore>,
        authority: String,
        audience: String,
        certificate_sha256: [u8; 32],
        query_version_min: u8,
        query_version_max: u8,
    ) -> Self {
        Self {
            families,
            nonces,
            authority,
            audience,
            certificate_sha256,
            query_version_min,
            query_version_max,
        }
    }

    /// Drop the outstanding nonces of a family that was logged out or kicked.
    pub(in crate::engine) fn cancel_nonces(&self, identity: &SessionIdentity) {
        self.nonces.cancel_family(identity);
    }

    fn reply(&self, session: &Session, request: &DbRequest, now_ns: u64) -> DbResponse {
        // The family of the connection the request arrived on.
        let identity = SessionIdentity::from_bytes(session.session_id);
        match request {
            DbRequest::OpenRestSession { authority } => self.open(&identity, authority, now_ns),
            DbRequest::IssueRestNonces { count } => self.issue(&identity, *count, now_ns),
            _ => db_error_response("internal_error", "rest control dispatch"),
        }
    }

    fn open(&self, identity: &SessionIdentity, authority: &str, now_ns: u64) -> DbResponse {
        if authority != self.authority {
            return db_error_response("validation", "not the configured REST authority");
        }
        let Ok(grant) = self.families.open_rest_session(
            identity,
            &self.audience,
            now_ns,
            self.query_version_min,
            self.query_version_max,
        ) else {
            return db_error_response("validation", "this connection has no session family");
        };
        // Nonces of a replaced REST session are useless.
        self.nonces.cancel_family(identity);
        DbResponse::RestSessionOpened {
            handle: grant.handle.as_bytes().to_vec(),
            generation: grant.generation.as_u64(),
            generation_nonce: grant.generation_nonce.as_bytes().to_vec(),
            certificate_sha256: self.certificate_sha256.to_vec(),
            expires_at_ns: grant.created_at_ns.saturating_add(SESSION_ABSOLUTE_TTL_NS),
            query_version_min: Some(grant.query_version_min),
            query_version_max: Some(grant.query_version_max),
        }
    }

    fn issue(&self, identity: &SessionIdentity, count: u32, now_ns: u64) -> DbResponse {
        let count = count as usize;
        if count == 0 || count > MAX_OUTSTANDING_REST_NONCES {
            return db_error_response("validation", "nonce count must be 1..=32");
        }
        match self
            .nonces
            .issue_for_family(&self.families, identity, count, now_ns)
        {
            Ok(issued) => {
                let mut nonces = Vec::with_capacity(issued.len() * 32);
                for nonce in &issued {
                    nonces.extend_from_slice(nonce.as_bytes());
                }
                DbResponse::RestNoncesIssued {
                    nonces,
                    ttl_ms: (self.nonces.nonce_ttl_ns() / 1_000_000) as u32,
                }
            }
            Err(RestNonceError::CapReached) => {
                db_error_response("server_busy", "outstanding REST nonce limit reached")
            }
            Err(RestNonceError::NoRestSession) => {
                db_error_response("validation", "open a REST session first")
            }
            Err(_) => db_error_response("internal_error", "REST nonce issuance failed"),
        }
    }
}

impl ShamirDbHandler {
    /// Attach the REST listener's control side; every clone sees it.
    pub(in crate::engine) fn bind_rest_control(&self, control: RestControl) {
        let _ = self.rest_control.set(control);
    }

    /// Answer a REST session request of a control connection.
    pub(in crate::engine) fn rest_reply(
        &self,
        session: &Session,
        request: &DbRequest,
    ) -> DbResponse {
        let Some(control) = self.rest_control.get() else {
            return db_error_response("not_supported", "REST is not enabled on this server");
        };
        match UnixNanos::try_now() {
            Ok(now) => control.reply(session, request, now.0),
            Err(_) => db_error_response("internal_error", "clock unavailable"),
        }
    }
}
