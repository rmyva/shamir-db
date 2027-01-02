//! The series of the listener. Labels come from closed sets: no key, name or
//! text of a request is one.

use shamir_transport_jack::{
    JackAuthenticationRefusal as Refused, JackServerEvent, JackServerObserver, JackTimeoutPhase,
};

const CONNECTIONS: &str = "shamir_jack_connections_total";
const REQUESTS: &str = "shamir_jack_requests_total";
const AMBIGUOUS_KEYS: &str = "shamir_jack_ambiguous_keys_total";
const SESSIONS: &str = "shamir_jack_sessions";
const AUTHENTICATION_RESULTS: [&str; 14] = [
    "auth_missing",
    "auth_malformed",
    "auth_unsupported_version",
    "auth_unknown_key",
    "auth_inactive_key",
    "auth_timestamp",
    "auth_signature",
    "auth_replay",
    "auth_unavailable",
    "auth_encryption_required",
    "auth_encryption_session",
    "auth_decryption",
    "auth_session_limit",
    "auth_other",
];

/// What became of one database request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::engine::server::jack) enum RequestOutcome {
    /// The handler answered, and not with a refusal.
    Answered,
    /// The handler refused it or failed.
    Refused,
    /// This listener refused it before the handler saw it.
    NotRun,
    /// It ran, and its reply cannot be shown.
    NotShown,
    /// The handler was given it, and the caller did not get the reply.
    Lost,
}

impl RequestOutcome {
    const ALL: [Self; 5] = [
        Self::Answered,
        Self::Refused,
        Self::NotRun,
        Self::NotShown,
        Self::Lost,
    ];

    pub(in crate::engine::server::jack) const fn label(self) -> &'static str {
        match self {
            Self::Answered => "answered",
            Self::Refused => "refused",
            Self::NotRun => "not_run",
            Self::NotShown => "not_shown",
            Self::Lost => "lost",
        }
    }
}

pub(super) fn count_request(outcome: RequestOutcome) {
    metrics::counter!(REQUESTS, "outcome" => outcome.label()).increment(1);
}

pub(in crate::engine::server::jack) fn count_ambiguous_key() {
    metrics::counter!(AMBIGUOUS_KEYS).increment(1);
}

pub(in crate::engine::server::jack) fn show_sessions(open: usize) {
    metrics::gauge!(SESSIONS).set(open as f64);
}

/// A scrape shows a counter only once it was touched.
pub(in crate::engine::server::jack) fn show_zero_counters() {
    metrics::counter!(AMBIGUOUS_KEYS).increment(0);
    for outcome in RequestOutcome::ALL {
        metrics::counter!(REQUESTS, "outcome" => outcome.label()).increment(0);
    }
    for result in AUTHENTICATION_RESULTS {
        metrics::counter!(CONNECTIONS, "result" => result).increment(0);
    }
}

/// Counts what the transport reports of each connection.
pub(in crate::engine::server::jack) struct TransportMetrics;

impl JackServerObserver for TransportMetrics {
    fn on_event(&self, event: JackServerEvent) {
        metrics::counter!(CONNECTIONS, "result" => connection_result(event)).increment(1);
    }
}

/// The label of every event of the transport. A new event does not compile
/// without one.
const fn connection_result(event: JackServerEvent) -> &'static str {
    match event {
        JackServerEvent::Served => "served",
        JackServerEvent::GateRefused => "gate_refused",
        JackServerEvent::ConnectionLimit => "connection_limit",
        JackServerEvent::AddressActiveLimit => "address_active_limit",
        JackServerEvent::AddressRateLimit => "address_rate_limit",
        JackServerEvent::RequestLimit => "request_limit",
        JackServerEvent::KeyRequestLimit => "key_request_limit",
        JackServerEvent::BufferLimit => "buffer_limit",
        JackServerEvent::AddressBufferLimit => "address_buffer_limit",
        JackServerEvent::HeadLimit => "head_limit",
        JackServerEvent::BodyLimit => "body_limit",
        JackServerEvent::ReplyLimit => "reply_limit",
        JackServerEvent::RequestRefused => "request_refused",
        JackServerEvent::InvalidDispatcherReply => "invalid_reply",
        JackServerEvent::DispatchFailed => "dispatch_failed",
        JackServerEvent::DispatchCut => "dispatch_cut",
        JackServerEvent::Cancellation => "cancelled",
        JackServerEvent::IoError => "io_error",
        JackServerEvent::Timeout(phase) => match phase {
            JackTimeoutPhase::Head => "timeout_head",
            JackTimeoutPhase::Body => "timeout_body",
            JackTimeoutPhase::Dispatch => "timeout_dispatch",
            JackTimeoutPhase::Write => "timeout_write",
            JackTimeoutPhase::Connection => "timeout_connection",
        },
        JackServerEvent::AuthenticationRefused(refusal) => match refusal {
            Refused::Missing => "auth_missing",
            Refused::Malformed => "auth_malformed",
            Refused::UnsupportedVersion => "auth_unsupported_version",
            Refused::UnknownKey => "auth_unknown_key",
            Refused::InactiveKey => "auth_inactive_key",
            Refused::Timestamp => "auth_timestamp",
            Refused::Signature => "auth_signature",
            Refused::Replay => "auth_replay",
            Refused::Unavailable => "auth_unavailable",
            Refused::EncryptionRequired => "auth_encryption_required",
            Refused::EncryptionSession => "auth_encryption_session",
            Refused::Decryption => "auth_decryption",
            Refused::SessionLimit => "auth_session_limit",
            Refused::Other => "auth_other",
        },
    }
}
