//! A request that has a place in the session of its key.

use std::sync::Arc;

use shamir_connect::common::handle::SessionIdentity;
use shamir_connect::server::family::cell::AdmissionPermit;
use shamir_connect::server::session::Session;

use super::key_sessions::KeySession;

/// Holds one of the places of the session while the request runs; the session
/// idles from its end, not from its start.
pub(in crate::engine::server::jack) struct AdmittedRequest {
    session: Arc<Session>,
    entry: Arc<KeySession>,
    _permit: AdmissionPermit,
}

impl AdmittedRequest {
    pub(super) fn new(
        session: Arc<Session>,
        entry: Arc<KeySession>,
        permit: AdmissionPermit,
    ) -> Self {
        Self {
            session,
            entry,
            _permit: permit,
        }
    }

    pub(in crate::engine::server::jack) fn session(&self) -> &Session {
        &self.session
    }

    /// The directory's identifier of the key.
    pub(in crate::engine::server::jack) fn kid(&self) -> &str {
        self.entry.kid()
    }

    pub(in crate::engine::server::jack) fn identity(&self) -> &SessionIdentity {
        self.entry.identity()
    }
}

impl Drop for AdmittedRequest {
    fn drop(&mut self) {
        self.entry.used_now();
    }
}
