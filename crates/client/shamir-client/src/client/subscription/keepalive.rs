//! The pings a connection sends by itself while it is quiet, so the server does
//! not drop a session that only waits for pushes.

use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use shamir_connect::common::credential::HolderSigner;
use shamir_connect::common::handle::HandleDigest;
use shamir_connect::common::proof_envelope::{
    AuthenticatedRequestEnvelope, ProofRequestFrame, SequenceClaimer,
};
use shamir_query_types::wire::DbRequest;
use shamir_transport_tcp::framing::write_frame_prereserved;
use tokio::sync::{watch, Mutex};
use zeroize::Zeroizing;

use crate::client::api::encode_request_into;
use crate::client::transport::{Lifecycle, WriteSink};
use crate::error::CloseCause;

/// Quiet time before a ping. One full quiet period after the last send is
/// still well within the 10 minutes a connection may send nothing and the 15
/// minutes a session may be idle.
pub const DEFAULT_KEEPALIVE: Duration = Duration::from_secs(180);

/// What a ping shares with the connection it keeps alive.
pub(crate) struct PingLink {
    pub(crate) write: Arc<Mutex<Option<WriteSink>>>,
    pub(crate) sequence: Arc<SequenceClaimer>,
    pub(crate) next_request_id: Arc<AtomicU32>,
    /// Milliseconds on [`mono_ms`] of the last successful send (a request or
    /// a ping). The keepalive deadline counts from this, never from the
    /// request-id counter.
    pub(crate) last_send: Arc<AtomicU64>,
    pub(crate) handle_digest: HandleDigest,
    pub(crate) generation: u64,
    pub(crate) generation_nonce: Zeroizing<[u8; 32]>,
    pub(crate) connection_nonce: Zeroizing<[u8; 32]>,
    pub(crate) holder: Arc<HolderSigner>,
    pub(crate) state: Lifecycle,
}

impl PingLink {
    /// Send one ping without waiting for the pong (the reader drops a reply
    /// nobody waits for). `seen_send` is the keepalive clock value the ping
    /// was armed against. `false`: the connection cannot carry another.
    ///
    /// cancel-safe: NO — a partial frame ends the connection.
    async fn ping(&self, seen_send: u64) -> bool {
        let mut body = Vec::new();
        if encode_request_into(&mut body, &DbRequest::Ping).is_err() {
            return false;
        }
        let mut write = tokio::select! {
            write = self.write.lock() => write,
            _ = self.state.closed_wait() => return false,
        };
        // The transport releaser may have taken the writer at the terminal
        // transition — nothing can carry the frame any more.
        let Some(write) = write.as_mut() else {
            return false;
        };
        // Re-check under the writer lock: a request that raced the wake may
        // have sent while the lock was contended — it re-arms the deadline,
        // the ping is skipped (a `true` keeps the task alive).
        if self.last_send.load(Ordering::Relaxed) != seen_send {
            return true;
        }
        if self.state.pending.closed.cause().is_some() {
            return false;
        }
        let Ok(request_id) =
            self.next_request_id
                .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
        else {
            return false;
        };
        // Claimed under the write lock: sequences keep the write order.
        let Some(sequence) = self.sequence.claim() else {
            self.state.shutdown(CloseCause::SequenceExhausted);
            return false;
        };
        let envelope = AuthenticatedRequestEnvelope {
            handle_digest: self.handle_digest,
            generation: self.generation,
            connection_nonce: *self.connection_nonce,
            generation_nonce: *self.generation_nonce,
            sequence,
            request_id: Some(request_id),
            body,
        };
        let frame = ProofRequestFrame::sign(envelope, self.holder.as_ref())
            .and_then(|frame| frame.to_msgpack());
        let Ok(frame) = frame else {
            self.state
                .shutdown(CloseCause::Protocol(Arc::from("proof frame encode")));
            return false;
        };
        let mut framed = Vec::with_capacity(frame.len() + 4);
        framed.extend_from_slice(&(frame.len() as u32).to_be_bytes());
        framed.extend_from_slice(&frame);
        // A blocked write must not outlive the connection: once the lifecycle
        // is terminal (e.g. the reader saw EOF), the frame is abandoned — it
        // can only be half out, and the connection is not reused.
        tokio::select! {
            sent = write_frame_prereserved(write, &framed) => match sent {
                Ok(_) => {
                    note_send(&self.last_send);
                    true
                }
                Err(error) => {
                    self.state
                        .shutdown(CloseCause::Io(Arc::from(format!("send: {error}"))));
                    false
                }
            },
            _ = self.state.closed_wait() => false,
        }
    }
}

/// Milliseconds on a process-wide monotonic clock, shared by the request send
/// path and the keepalive task (u64 ms does not wrap in practice). The tokio
/// clock keeps the value aligned with the sleeps (and with paused test time).
pub(crate) fn mono_ms() -> u64 {
    static START: OnceLock<tokio::time::Instant> = OnceLock::new();
    let start = *START.get_or_init(tokio::time::Instant::now);
    // A later runtime's clock may sit before the anchor: clamp to zero
    // instead of panicking on the underflow.
    tokio::time::Instant::now()
        .checked_duration_since(start)
        .unwrap_or_default()
        .as_millis() as u64
}

/// Record a successful send on the shared keepalive clock.
pub(crate) fn note_send(last_send: &AtomicU64) {
    last_send.store(mono_ms(), Ordering::Relaxed);
}

/// Ping whenever nothing was SENT for a whole `quiet` period; `None` waits
/// for another. Ends with the connection or the client.
pub(crate) async fn keepalive_task(link: PingLink, mut quiet: watch::Receiver<Option<Duration>>) {
    loop {
        // The guard is dropped before any `.await`: holding a watch `Ref`
        // across `changed()` would deadlock the sender.
        let period = {
            let borrowed = quiet.borrow_and_update();
            *borrowed
        };
        let Some(period) = period else {
            // Ping switched off: wait for a new period or the end — a sender
            // drop and a terminal transition race here, so select both.
            tokio::select! {
                changed = quiet.changed() => {
                    if changed.is_err() {
                        return;
                    }
                }
                _ = link.state.closed_wait() => return,
            }
            continue;
        };
        // The deadline counts from the LAST SUCCESSFUL SEND: a request in the
        // middle of a period only shortens the remaining wait, and waking on
        // a send re-arms for the remainder instead of a full period.
        let seen_send = link.last_send.load(Ordering::Relaxed);
        let due_ms = seen_send.saturating_add(period.as_millis() as u64);
        let remaining = Duration::from_millis(due_ms.saturating_sub(mono_ms()));
        tokio::select! {
            changed = quiet.changed() => {
                if changed.is_err() {
                    return;
                }
            }
            _ = link.state.closed_wait() => return,
            _ = tokio::time::sleep(remaining) => {
                // The ping re-checks the clock under the writer lock: a send
                // that raced the wake wins there, and the ping is skipped.
                if !link.ping(seen_send).await {
                    return;
                }
            }
        }
    }
}
