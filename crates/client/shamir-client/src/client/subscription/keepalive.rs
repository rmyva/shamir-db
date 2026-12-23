//! The pings a connection sends by itself while it is quiet, so the server does
//! not drop a session that only waits for pushes.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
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

/// Quiet time before a ping. Twice this is still within the 10 minutes a
/// connection may send nothing and the 15 minutes a session may be idle.
pub const DEFAULT_KEEPALIVE: Duration = Duration::from_secs(180);

/// What a ping shares with the connection it keeps alive.
pub(crate) struct PingLink {
    pub(crate) write: Arc<Mutex<WriteSink>>,
    pub(crate) sequence: Arc<SequenceClaimer>,
    pub(crate) next_request_id: Arc<AtomicU32>,
    pub(crate) handle_digest: HandleDigest,
    pub(crate) generation: u64,
    pub(crate) generation_nonce: Zeroizing<[u8; 32]>,
    pub(crate) connection_nonce: Zeroizing<[u8; 32]>,
    pub(crate) holder: Arc<HolderSigner>,
    pub(crate) state: Lifecycle,
}

impl PingLink {
    /// Send one ping without waiting for the pong (the reader drops a reply
    /// nobody waits for). `false`: the connection cannot carry another.
    ///
    /// cancel-safe: NO — a partial frame ends the connection.
    async fn ping(&self) -> bool {
        let mut body = Vec::new();
        if encode_request_into(&mut body, &DbRequest::Ping).is_err() {
            return false;
        }
        let mut write = tokio::select! {
            write = self.write.lock() => write,
            _ = self.state.closed_wait() => return false,
        };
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
        match write_frame_prereserved(&mut *write, &framed).await {
            Ok(_) => true,
            Err(error) => {
                self.state
                    .shutdown(CloseCause::Io(Arc::from(format!("send: {error}"))));
                false
            }
        }
    }
}

/// Ping whenever nothing was sent for a whole `quiet` period; `None` waits for
/// another. Ends with the connection or the client.
pub(crate) async fn keepalive_task(link: PingLink, mut quiet: watch::Receiver<Option<Duration>>) {
    let mut seen = link.next_request_id.load(Ordering::Relaxed);
    loop {
        let period = *quiet.borrow_and_update();
        let tick = async {
            match period {
                Some(period) => tokio::time::sleep(period).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            changed = quiet.changed() => {
                if changed.is_err() {
                    return;
                }
            }
            _ = link.state.closed_wait() => return,
            _ = tick => {
                if link.next_request_id.load(Ordering::Relaxed) == seen && !link.ping().await {
                    return;
                }
                seen = link.next_request_id.load(Ordering::Relaxed);
            }
        }
    }
}
