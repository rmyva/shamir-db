//! The audit records of the sessions of the listener, in the words of the other
//! transports.

use std::net::IpAddr;

use shamir_connect::common::types::TransportKind;
use shamir_connect::frames::session::listener_profile_name;
use shamir_connect::server::audit_chain::AuditChainWriter;
use shamir_connect::server::lockout::subnet_of;
use shamir_connect::server::Sid;

/// How a login with a key is called in `result`.
const KEY_LOGIN: &str = "key_login";

/// The fixed fields of one record.
pub(super) struct Event<'a> {
    pub(super) name: &'static str,
    pub(super) result: &'static str,
    pub(super) user: &'a str,
    pub(super) subnet: &'a str,
    pub(super) sid: Option<&'a Sid>,
}

/// Whose request it was and where it came from.
#[derive(Clone, Copy)]
pub(in crate::engine::server::jack) struct Origin<'a> {
    pub(in crate::engine::server::jack) user: &'a str,
    pub(in crate::engine::server::jack) kid: &'a str,
    pub(in crate::engine::server::jack) subnet: &'a str,
    pub(in crate::engine::server::jack) now_ns: u64,
}

#[derive(serde::Serialize)]
struct SessionDetails<'a> {
    kid: &'a str,
}

#[derive(serde::Serialize)]
struct RefusalDetails<'a> {
    /// The mcp-jack id of the key, a hash of its public half.
    key_id: &'a str,
    reason: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    revoked_accounts: Option<usize>,
}

/// A refused login, with the additional retained account count for an inactive key.
#[derive(Clone, Copy)]
pub(in crate::engine::server::jack) struct RefusalReason {
    reason: &'static str,
    revoked_accounts: Option<usize>,
}

impl From<&'static str> for RefusalReason {
    fn from(reason: &'static str) -> Self {
        Self {
            reason,
            revoked_accounts: None,
        }
    }
}

impl From<(&'static str, usize)> for RefusalReason {
    fn from((reason, revoked_accounts): (&'static str, usize)) -> Self {
        Self {
            reason,
            revoked_accounts: Some(revoked_accounts),
        }
    }
}

/// The network of an address, as every audit record names it.
pub(in crate::engine::server::jack) fn subnet_name(peer: IpAddr) -> String {
    format!("{:?}", subnet_of(peer))
}

/// The first request of a key opened its session. The later ones are found by
/// the same session prefix.
pub(in crate::engine::server::jack) fn audit_session_opened(
    audit: &AuditChainWriter,
    origin: Origin<'_>,
    sid: &Sid,
) {
    audit_login(audit, origin, sid, KEY_LOGIN);
}

/// The key of an open session was used from another network.
pub(in crate::engine::server::jack) fn audit_new_network(
    audit: &AuditChainWriter,
    origin: Origin<'_>,
    sid: &Sid,
) {
    audit_login(audit, origin, sid, "new_network");
}

fn audit_login(audit: &AuditChainWriter, origin: Origin<'_>, sid: &Sid, result: &'static str) {
    append(
        audit,
        Event {
            name: "auth_success",
            result,
            user: origin.user,
            subnet: origin.subnet,
            sid: Some(sid),
        },
        &SessionDetails { kid: origin.kid },
        origin.now_ns,
    );
}

/// The new session took the place of one that was not in use.
pub(in crate::engine::server::jack) fn audit_session_evicted(
    audit: &AuditChainWriter,
    origin: Origin<'_>,
    evicted: &Sid,
) {
    append(
        audit,
        Event {
            name: "session_evicted",
            result: "max_sessions_lru",
            user: origin.user,
            subnet: origin.subnet,
            sid: Some(evicted),
        },
        &SessionDetails { kid: origin.kid },
        origin.now_ns,
    );
}

/// A request with a valid signature got no session. The record names the key by
/// its mcp-jack id: the account may have no `kid` for it any longer.
pub(in crate::engine::server::jack) fn audit_login_refused(
    audit: &AuditChainWriter,
    origin: Origin<'_>,
    key_id: &str,
    reason: impl Into<RefusalReason>,
) {
    let refusal = reason.into();
    append(
        audit,
        Event {
            name: "auth_failed",
            result: KEY_LOGIN,
            user: origin.user,
            subnet: origin.subnet,
            sid: None,
        },
        &RefusalDetails {
            key_id,
            reason: refusal.reason,
            revoked_accounts: refusal.revoked_accounts,
        },
        origin.now_ns,
    );
}

pub(super) fn append(
    audit: &AuditChainWriter,
    event: Event<'_>,
    details: &impl serde::Serialize,
    now_ns: u64,
) {
    let details = match rmp_serde::to_vec_named(details) {
        Ok(details) => details,
        Err(error) => {
            tracing::error!(%error, event = event.name, "audit append skipped: encoding failed");
            return;
        }
    };
    let mut prefix = [0; 8];
    if let Some(sid) = event.sid {
        prefix.copy_from_slice(&sid[..8]);
    }
    if let Err(error) = audit.append(
        event.name,
        listener_profile_name(TransportKind::Jack),
        event.user,
        event.subnet,
        prefix,
        event.result,
        details,
        now_ns,
    ) {
        tracing::error!(%error, event = event.name, "audit append rejected event");
    }
}
