//! What one request was and what became of it, told once at its end.

use std::sync::Arc;

use shamir_connect::common::time::UnixNanos;
use shamir_connect::server::audit_chain::AuditChainWriter;
use shamir_transport_jack::JackReceipt;

use super::metrics::{count_request, RequestOutcome};
use super::session_audit::{append, Event};
use crate::engine::server::jack::identity::AdmittedRequest;
use crate::engine::server::jack::reply::{Held, HeldKind};

struct Caller {
    user: String,
    kid: String,
    sid: [u8; 32],
    subnet: String,
}

/// Follows the request and goes with its reply to the transport, which says
/// whether the reply was delivered. Dropped without that word, the reply is lost:
/// what the request opened or moved in its session ends, and a write is told in
/// the audit log, for only there it can be read that it may have happened.
pub(in crate::engine::server::jack) struct RequestRecord {
    audit: Arc<AuditChainWriter>,
    request_id: u32,
    caller: Option<Caller>,
    operation: &'static str,
    writes: bool,
    /// Whether the handler was given the request.
    started: bool,
    held: Option<Held>,
    /// What had to end because its reply cannot be shown or was lost.
    ended: Option<HeldKind>,
    outcome: RequestOutcome,
    delivered: bool,
}

#[derive(serde::Serialize)]
struct LostReplyDetails<'a> {
    kid: &'a str,
    request_id: u32,
    operation: &'static str,
    /// `transaction` when it was rolled back, so that the write did not happen.
    #[serde(skip_serializing_if = "Option::is_none")]
    ended: Option<&'static str>,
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
            held: None,
            ended: None,
            outcome: RequestOutcome::NotRun,
            delivered: false,
        }
    }

    pub(in crate::engine::server::jack) fn request_id(&self) -> u32 {
        self.request_id
    }

    pub(in crate::engine::server::jack) fn called_by(
        &mut self,
        admitted: &AdmittedRequest,
        subnet: String,
    ) {
        self.caller = Some(Caller {
            user: admitted.session().username.clone(),
            kid: admitted.kid().to_owned(),
            sid: *admitted.identity().as_bytes(),
            subnet,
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

    /// The handler gets the request now, which moves `held`.
    pub(in crate::engine::server::jack) fn starts(&mut self, held: Option<Held>) {
        self.started = true;
        self.held = held;
    }

    /// The handler refused the request before anything of it ran.
    pub(in crate::engine::server::jack) fn did_not_run(&mut self) {
        self.started = false;
        self.held = None;
    }

    /// The request opened `held`.
    pub(in crate::engine::server::jack) fn opened(&mut self, held: Option<Held>) {
        self.held = held;
    }

    pub(in crate::engine::server::jack) fn ended(&mut self, outcome: RequestOutcome) {
        self.outcome = outcome;
    }

    /// The reply cannot be shown, so its state is as useless as after a lost
    /// one.
    pub(in crate::engine::server::jack) fn not_shown(&mut self) {
        self.outcome = RequestOutcome::NotShown;
        self.end_held();
    }

    /// Once: a second call would forget what the first has ended.
    fn end_held(&mut self) {
        if self.held.is_none() {
            return;
        }
        self.ended = self.held.take().and_then(Held::end);
    }
}

impl JackReceipt for RequestRecord {
    fn delivered(mut self: Box<Self>) {
        self.delivered = true;
    }
}

impl Drop for RequestRecord {
    fn drop(&mut self) {
        if self.started && !self.delivered {
            self.outcome = RequestOutcome::Lost;
            self.end_held();
        }
        count_request(self.outcome);
        let untold = matches!(
            self.outcome,
            RequestOutcome::Lost | RequestOutcome::NotShown
        );
        let Some(caller) = self.caller.as_ref().filter(|_| untold) else {
            return;
        };
        let outcome = self.outcome.label();
        let ended = self.ended.map(HeldKind::label);
        if !self.writes {
            tracing::debug!(
                request_id = self.request_id,
                operation = self.operation,
                outcome,
                ended,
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
            ended,
            "the caller of a mcp-jack write got no reply; unless its transaction ended, the write \
             may have happened"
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
                subnet: &caller.subnet,
                sid: Some(&caller.sid),
            },
            &LostReplyDetails {
                kid: &caller.kid,
                request_id: self.request_id,
                operation: self.operation,
                ended,
            },
            now.0,
        );
    }
}
