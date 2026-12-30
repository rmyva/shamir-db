//! The audit record of a session the listener opened.

use shamir_connect::common::types::TransportKind;
use shamir_connect::frames::session::listener_profile_name;
use shamir_connect::server::audit_chain::AuditChainWriter;
use shamir_connect::server::Sid;

#[derive(serde::Serialize)]
struct SessionDetails<'a> {
    kid: &'a str,
}

/// Written as the login of a key is, and names the key too. The requests of the
/// session are found by the same session prefix.
pub(in crate::engine::server::jack) fn audit_session_opened(
    audit: &AuditChainWriter,
    user: &str,
    kid: &str,
    sid: &Sid,
    now_ns: u64,
) {
    append(
        audit,
        Event {
            name: "auth_success",
            result: "key_login",
            user,
            sid_prefix: sid_prefix(sid),
        },
        &SessionDetails { kid },
        now_ns,
    );
}

pub(super) fn sid_prefix(sid: &Sid) -> [u8; 8] {
    let mut prefix = [0; 8];
    prefix.copy_from_slice(&sid[..8]);
    prefix
}

/// The fixed fields of one record.
pub(super) struct Event<'a> {
    pub(super) name: &'static str,
    pub(super) result: &'static str,
    pub(super) user: &'a str,
    pub(super) sid_prefix: [u8; 8],
}

/// The transport tells no peer address, so the subnet stays empty.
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
    if let Err(error) = audit.append(
        event.name,
        listener_profile_name(TransportKind::Jack),
        event.user,
        "",
        event.sid_prefix,
        event.result,
        details,
        now_ns,
    ) {
        tracing::error!(%error, event = event.name, "audit append rejected event");
    }
}
