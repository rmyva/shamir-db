//! Server-side of the connection protocol.
//!
//! Modules are grouped into topical subfolders; every module is re-exported
//! here so its public path stays `shamir_connect::server::<module>`.

#[cfg(test)]
mod tests;

mod auth;
mod infra;
mod limits;
mod ops;
mod state;

pub use auth::{activation, bootstrap, changepw, handshake, key_login};
pub use infra::{audit_chain, config, conn_services, dispatch};
pub use limits::{argon2_semaphore, lockout, rate_limit};
pub use ops::{admin, rotation, user_record};
pub use state::{admission, family, rest_nonce, session};

pub use conn_services::{ConnectionServices, PushRejected, PushSink};
pub use dispatch::{dispatch_request, DispatchOutcome, RequestHandler};
pub use session::{PendingChangePwChallenge, Session, SessionPermissions, SessionStore};
pub use state::admission::{Admission, AdmitReject, SessionRequestSlot, Sid, ACTIVE_WINDOW_NS};

pub use config::{ListenerPolicy, ServerSecrets};
pub use handshake::{
    AuthInitView, AuthOkView, ChallengeView, IdentitySnapshot, ProofOutcome, ServerHandshake,
    SESSION_MAX_AGE_NS,
};
pub use user_record::UserRecord;
