use std::sync::Arc;

use shamir_connect::common::time::UnixNanos;
use shamir_connect::server::audit_chain::AuditChainWriter;
use shamir_connect::server::session::Session;
use tokio::task::JoinHandle;

/// Payload of one shape-statistics reset (`reset_shape_stats`): the
/// repository name ONLY.
///
/// The reset destroys node-local telemetry; there is no per-shape, counter
/// or user data to record, and none may enter the audit chain. The repo
/// name is the operator-visible target of the admin operation, never
/// sensitive (the same name already appears in `alter_repo` payloads).
#[derive(serde::Serialize)]
struct ShapeResetAuditDetails<'a> {
    repo: &'a str,
}

// Report a detached audit job discarded before execution (e.g. during runtime
// teardown), so a refused spawn is visible and its slot is accounted.
pub(super) struct PendingDetachedAudit {
    dispatcher: tracing::Dispatch,
    completed: bool,
    // Field drop order: release the writer before signalling idle.
    audit: Arc<AuditChainWriter>,
    slot: super::CancelAuditSlot,
    /// The operation-specific message logged when the job never ran.
    dropped_message: &'static str,
}

impl PendingDetachedAudit {
    pub(super) fn complete(mut self, appended: bool) {
        self.completed = true;
        self.slot.appended = appended;
    }
}

impl Drop for PendingDetachedAudit {
    fn drop(&mut self) {
        if !self.completed {
            tracing::dispatcher::with_default(&self.dispatcher, || {
                tracing::error!(class = self.slot.class.label(), "{}", self.dropped_message);
            });
        }
    }
}

/// One detached audit append job.
pub(super) struct DetachedAuditJob<'a> {
    pub(super) queue: &'a Arc<super::CancelRefusalAudit>,
    pub(super) audit: &'a Arc<AuditChainWriter>,
    pub(super) session: &'a Session,
    pub(super) operation: &'static str,
    pub(super) details: Vec<u8>,
    pub(super) class: super::AuditEventClass,
    pub(super) dropped_message: &'static str,
    pub(super) rejected_message: &'static str,
    pub(super) result: String,
}

fn record_class_drop(queue: &super::CancelRefusalAudit, class: super::AuditEventClass) -> usize {
    if class == super::AuditEventClass::Security {
        queue.record_security_drop()
    } else {
        queue.record_observability_drop()
    }
}

/// Clock gate shared by detached audit enqueues; failure records a drop before reservation.
pub(super) fn detached_audit_now(
    queue: &super::CancelRefusalAudit,
    class: super::AuditEventClass,
) -> Option<u64> {
    #[cfg(test)]
    let clock_failure = queue.fail_clock.load(std::sync::atomic::Ordering::Acquire);
    #[cfg(not(test))]
    let clock_failure = false;
    if clock_failure {
        let dropped = record_class_drop(queue, class);
        tracing::error!(
            class = class.label(),
            dropped,
            "audit append skipped: clock unavailable"
        );
        return None;
    }
    match UnixNanos::try_now() {
        Ok(now) => Some(now.as_u64()),
        Err(error) => {
            let dropped = record_class_drop(queue, class);
            tracing::error!(
                %error,
                class = class.label(),
                dropped,
                "audit append skipped: clock unavailable"
            );
            None
        }
    }
}

/// Shared bounded detached-audit admission and spawn path.
pub(super) fn spawn_detached_audit(job: DetachedAuditJob<'_>) -> Option<JoinHandle<()>> {
    let DetachedAuditJob {
        queue,
        audit,
        session,
        operation,
        details,
        class,
        dropped_message,
        rejected_message,
        result,
    } = job;
    #[cfg(test)]
    if let Some(pause) = queue.pause_before_spawn.as_ref() {
        pause();
    }
    // Clock gate precedes the gate; registry contention refuses before any slot.
    let now_ns = detached_audit_now(queue, class)?;
    let mut handles = match queue.try_spawn_gate() {
        Some(handles) => handles,
        None => {
            if class == super::AuditEventClass::Security {
                queue.record_security_drop();
            } else {
                queue.record_observability_drop();
            }
            return None;
        }
    };
    if queue.state.load(std::sync::atomic::Ordering::Acquire) & super::CLOSED != 0 {
        drop(handles);
        record_class_drop(queue, class);
        return None;
    }
    let slot = match queue.reserve_verdict(&session.username, class) {
        Ok(slot) => slot,
        Err(verdict) => {
            drop(handles);
            queue.log_refusal(verdict, class);
            return None;
        }
    };
    let mut session_prefix = [0u8; 8];
    session_prefix.copy_from_slice(&session.session_id[..8]);
    let transport = super::transport_name(session.transport_kind);
    let username = session.username.clone();
    let pending = PendingDetachedAudit {
        dispatcher: tracing::dispatcher::get_default(Clone::clone),
        completed: false,
        audit: Arc::clone(audit),
        slot,
        dropped_message,
    };
    #[cfg(test)]
    super::fire_spawn_window_probe();
    // The decision is taken BEFORE spawn, and the abort handle is registered under
    // the same gate close()/discard_queued() use.
    let handle = tokio::task::spawn_blocking(move || {
        let guard = pending;
        let appended = tracing::dispatcher::with_default(&guard.dispatcher, || {
            if let Err(error) = guard.audit.append(
                operation,
                transport,
                username,
                "",
                session_prefix,
                result,
                details,
                now_ns,
            ) {
                tracing::error!(%error, "{}", rejected_message);
                return false;
            }
            true
        });
        guard.complete(appended);
    });
    handles.retain(|queued| !queued.is_finished());
    handles.push(handle.abort_handle());
    drop(handles);
    Some(handle)
}

/// Encode `details` and queue one `Security` event of `operation`.
fn enqueue_security_audit(
    queue: &Arc<super::CancelRefusalAudit>,
    audit: &Arc<AuditChainWriter>,
    session: &Session,
    operation: &'static str,
    details: &impl serde::Serialize,
    dropped_message: &'static str,
    rejected_message: &'static str,
) -> Option<JoinHandle<()>> {
    let details = match rmp_serde::to_vec_named(details) {
        Ok(details) => details,
        Err(error) => {
            tracing::error!(%error, operation, "audit append skipped: encoding failed");
            return None;
        }
    };
    spawn_detached_audit(DetachedAuditJob {
        queue,
        audit,
        session,
        operation,
        details,
        class: super::AuditEventClass::Security,
        dropped_message,
        rejected_message,
        result: "ok".to_owned(),
    })
}

pub(in crate::engine::db_handler) fn enqueue_shape_reset_audit(
    queue: &Arc<super::CancelRefusalAudit>,
    audit: &Arc<AuditChainWriter>,
    session: &Session,
    repo: &str,
) -> Option<JoinHandle<()>> {
    enqueue_security_audit(
        queue,
        audit,
        session,
        "reset_shape_stats",
        &ShapeResetAuditDetails { repo },
        "shape reset audit job dropped before append completed",
        "audit append rejected shape reset",
    )
}

/// Payload of a `logout` or `kick_sessions` event: names, the chosen activity
/// handle and a count; never a session identity or handle secret.
#[derive(serde::Serialize)]
struct SessionEndAuditDetails<'a> {
    user: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    session: Option<u64>,
    ended: u32,
}

pub(in crate::engine::db_handler) fn enqueue_session_end_audit(
    queue: &Arc<super::CancelRefusalAudit>,
    audit: &Arc<AuditChainWriter>,
    session: &Session,
    operation: &'static str,
    user: &str,
    target: Option<u64>,
    ended: u32,
) -> Option<JoinHandle<()>> {
    enqueue_security_audit(
        queue,
        audit,
        session,
        operation,
        &SessionEndAuditDetails {
            user,
            session: target,
            ended,
        },
        "session end audit job dropped before append completed",
        "audit append rejected session end",
    )
}
