//! What one request was and what became of it, told once at its end.

use std::sync::Arc;

use shamir_connect::common::time::UnixNanos;
use shamir_connect::server::audit_chain::AuditChainWriter;

use super::metrics::{count_request, RequestOutcome};
use super::session_audit::{append, sid_prefix, Event};
use crate::engine::server::jack::identity::AdmittedRequest;

/// State of the session a request opened, useless to a caller who got no reply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::engine::server::jack) enum Opened {
    Transaction,
    Cursor(u64),
}

struct Caller {
    user: String,
    kid: String,
    sid: [u8; 32],
}

/// Counts the request when it is dropped, wherever it ended. A write whose
/// caller got no reply is written to the audit log too: only there it is told
/// that the write may have happened.
pub(in crate::engine::server::jack) struct RequestRecord {
    audit: Arc<AuditChainWriter>,
    request_id: u32,
    caller: Option<Caller>,
    operation: &'static str,
    writes: bool,
    /// Whether the handler was given the request.
    started: bool,
    opened: Option<Opened>,
    outcome: RequestOutcome,
}

#[derive(serde::Serialize)]
struct LostReplyDetails<'a> {
    kid: &'a str,
    request_id: u32,
    operation: &'static str,
}

impl RequestRecord {
    pub(in crate::engine::server::jack) fn new(
        audit: Arc<AuditChainWriter>,
        request_id: u32,
    ) -> Self {
        Self {
            audit,
            request_id,
            caller: None,
            operation: "unread",
            writes: false,
            started: false,
            opened: None,
            // What it stays when the work is dropped half way.
            outcome: RequestOutcome::Lost,
        }
    }

    pub(in crate::engine::server::jack) fn request_id(&self) -> u32 {
        self.request_id
    }

    pub(in crate::engine::server::jack) fn called_by(&mut self, admitted: &AdmittedRequest) {
        self.caller = Some(Caller {
            user: admitted.session().username.clone(),
            kid: admitted.kid().to_owned(),
            sid: *admitted.identity().as_bytes(),
        });
    }

    /// `operation` is a name of ours, never text of the request.
    pub(in crate::engine::server::jack) fn asks_for(
        &mut self,
        operation: &'static str,
        writes: bool,
    ) {
        self.operation = operation;
        self.writes = writes;
    }

    pub(in crate::engine::server::jack) fn started(&mut self) {
        self.started = true;
    }

    pub(in crate::engine::server::jack) fn opened(&mut self, opened: Opened) {
        self.opened = Some(opened);
    }

    pub(in crate::engine::server::jack) fn ended(&mut self, outcome: RequestOutcome) {
        self.outcome = outcome;
    }

    /// The answer was ready and nobody took it. Returns what the request opened
    /// and in which session, to be given back.
    pub(in crate::engine::server::jack) fn undelivered(&mut self) -> Option<(Opened, [u8; 32])> {
        self.outcome = RequestOutcome::Lost;
        let sid = self.caller.as_ref()?.sid;
        Some((self.opened.take()?, sid))
    }
}

impl Drop for RequestRecord {
    fn drop(&mut self) {
        count_request(self.outcome);
        let untold = matches!(
            self.outcome,
            RequestOutcome::Lost | RequestOutcome::NotShown
        );
        let Some(caller) = self.caller.as_ref().filter(|_| untold && self.started) else {
            return;
        };
        let outcome = self.outcome.label();
        if !self.writes {
            tracing::debug!(
                request_id = self.request_id,
                operation = self.operation,
                outcome,
                "the caller of a mcp-jack request got no reply"
            );
            return;
        }
        tracing::warn!(
            user = caller.user,
            kid = caller.kid,
            request_id = self.request_id,
            operation = self.operation,
            outcome,
            "the caller of a mcp-jack write got no reply; the write may have happened"
        );
        let Ok(now) = UnixNanos::try_now() else {
            tracing::error!("audit append skipped: clock unavailable");
            return;
        };
        append(
            &self.audit,
            Event {
                name: "jack_reply_lost",
                result: outcome,
                user: &caller.user,
                sid_prefix: sid_prefix(&caller.sid),
            },
            &LostReplyDetails {
                kid: &caller.kid,
                request_id: self.request_id,
                operation: self.operation,
            },
            now.0,
        );
    }
}
