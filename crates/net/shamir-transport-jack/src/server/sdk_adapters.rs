//! mcp-jack SDK state, nonce, and native-tool adapters.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use mcp_jack::encoding::{encode_b64url, key_id};
use mcp_jack::error::JackError;
use mcp_jack::server::state::{RegistryEntry, StateEdit, StateStore, StateView};
use mcp_jack::server::verify::{NativeCall, NativeResult, NativeTools, TOOL_WHOAMI};

use crate::dispatch::JackKeyStore;
use crate::nonce::BoundedNonceAdmission;

pub(super) fn unix_seconds() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| i64::try_from(duration.as_secs()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

pub(super) struct KeyState {
    pub(super) keys: Arc<dyn JackKeyStore>,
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

pub(super) struct SdkNonceAdapter {
    pub(super) bounded: Arc<BoundedNonceAdmission>,
    pub(super) start: i64,
    pub(super) window: i64,
}
impl mcp_jack::server::nonce::NonceAdmission for SdkNonceAdapter {
    fn admit_nonce(
        &self,
        kid: &str,
        nonce: &str,
        now: i64,
        retain_until: i64,
    ) -> Result<mcp_jack::server::nonce::NonceDecision, mcp_jack::server::nonce::NonceAdmissionError>
    {
        if retain_until.saturating_sub(self.window) < self.start {
            return Err(mcp_jack::server::nonce::NonceAdmissionError::Unavailable);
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
