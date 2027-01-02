//! mcp-jack SDK state, nonce, and native-tool adapters.

use std::future::Future;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use mcp_jack::encoding::{encode_b64url, key_id};
use mcp_jack::error::JackError;
use mcp_jack::server::nonce::{NonceAdmission, NonceAdmissionError, NonceDecision};
use mcp_jack::server::state::{RegistryEntry, StateEdit, StateStore, StateView};
use mcp_jack::server::verify::{NativeCall, NativeResult, NativeTools, TOOL_WHOAMI};

use crate::config::JackEncryption;
use crate::dispatch::JackKeyStore;
use crate::nonce::BoundedNonceAdmission;

// Request-scoped hook for a registered key that the SDK finds inactive. The caller must
// independently verify the captured request before reporting an inactive-key audit event.
tokio::task_local! {
    static INACTIVE_LOOKUP_AUDIT: Box<dyn Fn(&str) + Send + Sync>;
}

pub(super) async fn with_lookup_audit<F>(
    audit: impl Fn(&str) + Send + Sync + 'static,
    future: F,
) -> F::Output
where
    F: Future,
{
    INACTIVE_LOOKUP_AUDIT.scope(Box::new(audit), future).await
}

/// How far the signing time of a request may be from the clock of the verifier.
pub(super) const WINDOW_SECONDS: i64 = 30;

pub(super) fn unix_seconds() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| i64::try_from(duration.as_secs()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

/// The key store as the registry of the SDK.
pub(super) struct KeyState {
    pub(super) keys: Arc<dyn JackKeyStore>,
}

impl KeyState {
    pub(super) fn lookup_registered_key(&self, kid: &str) -> Option<([u8; 32], String)> {
        let key = self.keys.lookup(kid)?;
        if key.key_id != kid || key_id(&key.public_key) != kid {
            return None;
        }
        Some((key.public_key, key.user_name))
    }

    pub(super) fn is_active(&self, key_id: &str) -> bool {
        self.keys.is_active(key_id)
    }

    pub(super) fn inactive_key_verified(
        &self,
        key_id: &str,
        user_name: &str,
        peer: std::net::IpAddr,
    ) {
        self.keys.inactive_key_verified(key_id, user_name, peer);
    }
}

impl StateStore for KeyState {
    fn view(&self) -> StateView {
        StateView::default()
    }

    fn lookup(&self, kid: &str) -> Option<RegistryEntry> {
        let key = self.keys.lookup(kid)?;
        if key.key_id != kid || key_id(&key.public_key) != kid {
            return None;
        }
        if !self.keys.is_active(kid) {
            let _ = INACTIVE_LOOKUP_AUDIT.try_with(|audit| audit(kid));
            return None;
        }
        Some(RegistryEntry {
            kid: key.key_id,
            public_key: encode_b64url(&key.public_key),
            name: key.user_name,
            admin: false,
            not_before: None,
            not_after: None,
        })
    }

    fn lookup_invite(&self, _invite_id: &str) -> Option<mcp_jack::server::state::InviteRecord> {
        None
    }

    fn has_live_invite(&self, _now: i64) -> bool {
        false
    }

    fn update(
        &self,
        _f: &mut dyn FnMut(&mut StateEdit) -> Result<(), JackError>,
    ) -> Result<(), JackError> {
        Err(JackError::new(
            403,
            "operation_denied",
            "jack user and invite administration is disabled",
        ))
    }
}

/// The earliest signing time accepted by a listener that started at `start` (Unix seconds).
///
/// Nonces are forgotten with the process. A plain request signed up to one window after the start
/// may come from a clock that is ahead and may have run before the restart, so it is refused.
/// Encrypted sessions end with the process, so `Required` needs no margin; the nonce admission
/// does not see which requests were encrypted, so the margin covers all of `Optional`. The start
/// lies somewhere inside the second `start`, therefore the end of the window is refused as well.
pub(super) fn earliest_signing_time(encryption: JackEncryption, start: i64) -> i64 {
    match encryption {
        JackEncryption::Required => start,
        JackEncryption::Optional => start.saturating_add(WINDOW_SECONDS + 1),
    }
}

/// The bounded store behind the rule of [`earliest_signing_time`].
pub(super) struct SdkNonceAdapter {
    pub(super) bounded: BoundedNonceAdmission,
    pub(super) signed_from: i64,
}
impl NonceAdmission for SdkNonceAdapter {
    fn admit_nonce(
        &self,
        kid: &str,
        nonce: &str,
        now: i64,
        retain_until: i64,
    ) -> Result<NonceDecision, NonceAdmissionError> {
        // The SDK passes the signing time plus the window.
        if retain_until.saturating_sub(WINDOW_SECONDS) < self.signed_from {
            return Err(NonceAdmissionError::Unavailable);
        }
        self.bounded.decide(kid, nonce, now, retain_until)
    }
}

pub(super) struct WhoamiOnly;
impl NativeTools for WhoamiOnly {
    fn call(&self, call: &mut NativeCall) -> Result<NativeResult, JackError> {
        if call.tool != TOOL_WHOAMI {
            return Err(JackError::new(
                403,
                "operation_denied",
                "operation is not permitted",
            ));
        }
        let caller = call
            .caller
            .ok_or_else(|| JackError::new(401, "unknown_key", "unknown key"))?;
        Ok(NativeResult::new(serde_json::json!({
            "kid": caller.kid,
            "name": caller.name,
            "admin": false,
            "not_before": caller.not_before,
            "not_after": caller.not_after,
        })))
    }
}
