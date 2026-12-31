//! Single atomic per-connection observer outcome.

use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;

use crate::config::{
    JackAuthenticationRefusal, JackServerEvent, JackServerObserver, JackTimeoutPhase,
};

macro_rules! outcome_mappings {
    ($(($pattern:pat => $code:literal => $event:expr)),+ $(,)?) => {
        fn outcome_code(event: JackServerEvent) -> u8 {
            match event {
                $($pattern => $code,)+
            }
        }

        fn outcome_event(code: u8) -> JackServerEvent {
            match code {
                $($code => $event,)+
                _ => JackServerEvent::Cancellation,
            }
        }
    };
}

outcome_mappings! {
    (JackServerEvent::GateRefused => 1 => JackServerEvent::GateRefused),
    (JackServerEvent::AddressActiveLimit => 2 => JackServerEvent::AddressActiveLimit),
    (JackServerEvent::AddressRateLimit => 3 => JackServerEvent::AddressRateLimit),
    (JackServerEvent::ConnectionLimit => 4 => JackServerEvent::ConnectionLimit),
    (JackServerEvent::RequestLimit => 5 => JackServerEvent::RequestLimit),
    (JackServerEvent::AuthenticationRefused(JackAuthenticationRefusal::Missing) => 6 => JackServerEvent::AuthenticationRefused(JackAuthenticationRefusal::Missing)),
    (JackServerEvent::AuthenticationRefused(JackAuthenticationRefusal::Malformed) => 7 => JackServerEvent::AuthenticationRefused(JackAuthenticationRefusal::Malformed)),
    (JackServerEvent::AuthenticationRefused(JackAuthenticationRefusal::UnsupportedVersion) => 8 => JackServerEvent::AuthenticationRefused(JackAuthenticationRefusal::UnsupportedVersion)),
    (JackServerEvent::AuthenticationRefused(JackAuthenticationRefusal::UnknownKey) => 9 => JackServerEvent::AuthenticationRefused(JackAuthenticationRefusal::UnknownKey)),
    (JackServerEvent::AuthenticationRefused(JackAuthenticationRefusal::InactiveKey) => 10 => JackServerEvent::AuthenticationRefused(JackAuthenticationRefusal::InactiveKey)),
    (JackServerEvent::AuthenticationRefused(JackAuthenticationRefusal::Timestamp) => 11 => JackServerEvent::AuthenticationRefused(JackAuthenticationRefusal::Timestamp)),
    (JackServerEvent::AuthenticationRefused(JackAuthenticationRefusal::Signature) => 12 => JackServerEvent::AuthenticationRefused(JackAuthenticationRefusal::Signature)),
    (JackServerEvent::AuthenticationRefused(JackAuthenticationRefusal::Replay) => 13 => JackServerEvent::AuthenticationRefused(JackAuthenticationRefusal::Replay)),
    (JackServerEvent::AuthenticationRefused(JackAuthenticationRefusal::Unavailable) => 14 => JackServerEvent::AuthenticationRefused(JackAuthenticationRefusal::Unavailable)),
    (JackServerEvent::AuthenticationRefused(JackAuthenticationRefusal::Other) => 15 => JackServerEvent::AuthenticationRefused(JackAuthenticationRefusal::Other)),
    (JackServerEvent::Timeout(JackTimeoutPhase::Head) => 16 => JackServerEvent::Timeout(JackTimeoutPhase::Head)),
    (JackServerEvent::Timeout(JackTimeoutPhase::Body) => 17 => JackServerEvent::Timeout(JackTimeoutPhase::Body)),
    (JackServerEvent::Timeout(JackTimeoutPhase::Dispatch) => 18 => JackServerEvent::Timeout(JackTimeoutPhase::Dispatch)),
    (JackServerEvent::Timeout(JackTimeoutPhase::Write) => 19 => JackServerEvent::Timeout(JackTimeoutPhase::Write)),
    (JackServerEvent::Timeout(JackTimeoutPhase::Connection) => 20 => JackServerEvent::Timeout(JackTimeoutPhase::Connection)),
    (JackServerEvent::Cancellation => 21 => JackServerEvent::Cancellation),
    (JackServerEvent::IoError => 22 => JackServerEvent::IoError),
    (JackServerEvent::RequestRefused => 23 => JackServerEvent::RequestRefused),
    (JackServerEvent::BodyLimit => 24 => JackServerEvent::BodyLimit),
    (JackServerEvent::ReplyLimit => 25 => JackServerEvent::ReplyLimit),
    (JackServerEvent::Served => 26 => JackServerEvent::Served),
    (JackServerEvent::AuthenticationRefused(JackAuthenticationRefusal::EncryptionRequired) => 27 => JackServerEvent::AuthenticationRefused(JackAuthenticationRefusal::EncryptionRequired)),
    (JackServerEvent::AuthenticationRefused(JackAuthenticationRefusal::EncryptionSession) => 28 => JackServerEvent::AuthenticationRefused(JackAuthenticationRefusal::EncryptionSession)),
    (JackServerEvent::AuthenticationRefused(JackAuthenticationRefusal::Decryption) => 29 => JackServerEvent::AuthenticationRefused(JackAuthenticationRefusal::Decryption)),
    (JackServerEvent::AuthenticationRefused(JackAuthenticationRefusal::SessionLimit) => 30 => JackServerEvent::AuthenticationRefused(JackAuthenticationRefusal::SessionLimit)),
    (JackServerEvent::HeadLimit => 31 => JackServerEvent::HeadLimit),
    (JackServerEvent::BufferLimit => 32 => JackServerEvent::BufferLimit),
    (JackServerEvent::InvalidDispatcherReply => 33 => JackServerEvent::InvalidDispatcherReply),
    (JackServerEvent::DispatchFailed => 34 => JackServerEvent::DispatchFailed),
    (JackServerEvent::DispatchCut => 35 => JackServerEvent::DispatchCut),
    (JackServerEvent::KeyRequestLimit => 36 => JackServerEvent::KeyRequestLimit),
    (JackServerEvent::AddressBufferLimit => 37 => JackServerEvent::AddressBufferLimit),
}

/// Marks the outcome of a connection; the first one stands. Only `DispatchCut` is provisional:
/// it is marked when the dispatch starts, so that it remains when nothing else follows.
pub(super) fn mark_outcome(outcome: &AtomicU8, event: JackServerEvent) {
    let cut = outcome_code(JackServerEvent::DispatchCut);
    // How a connection broke says less than that a request was in progress.
    let broken = matches!(
        event,
        JackServerEvent::IoError | JackServerEvent::Cancellation
    );
    let _ = outcome.fetch_update(Ordering::AcqRel, Ordering::Acquire, |current| {
        (current == 0 || (current == cut && !broken)).then_some(outcome_code(event))
    });
}

/// Whether the connection carried its reply to the end, and not an error in its place.
pub(super) fn is_served(outcome: &AtomicU8) -> bool {
    outcome.load(Ordering::Acquire) == outcome_code(JackServerEvent::Served)
}

/// Reports the marked outcome of one connection when it is dropped.
pub(crate) struct OutcomeGuard {
    pub(crate) outcome: Arc<AtomicU8>,
    pub(crate) observer: Arc<dyn JackServerObserver>,
}
impl Drop for OutcomeGuard {
    fn drop(&mut self) {
        let event = outcome_event(self.outcome.load(Ordering::Acquire));
        self.observer.on_event(event);
    }
}
