use shamir_connect::common::envelope::ROLE_PUSH;
use shamir_connect::server::conn_services::{PreparedPush, PushRejected, PushSink};
use tokio::sync::mpsc;

use crate::byte_budget::ByteBudget;
use crate::connection::request_loop::{prereserve_frame, WriterMsg};

/// Bytes of a push frame around its payload: the head of the array and the role.
const WRAPPER_BYTES: usize = 2;

/// Adapts the writer's mpsc channel into a [`PushSink`] for subscription bridges.
///
/// Every push reserves its exact framed bytes (4-byte length prefix
/// included) against the connection's shared response budget, under the
/// SAME session key and reply-budget share as replies (RI-15). A refusal —
/// the cap or the session's share is spent — is the existing bridge
/// back-pressure ([`PushRejected`]); it never waits, and the frame is
/// never queued. A prepared push that hits a FULL queue keeps its buffer
/// and reservation across retries until a slot frees. The reservation rides
/// inside the queued [`WriterMsg::Push`] and is released by the writer
/// after the awaited write; teardown drops queued messages whole, releasing
/// their bytes.
pub(crate) struct MpscPushSink {
    tx: mpsc::Sender<WriterMsg>,
    budget: ByteBudget,
    session: [u8; 32],
    /// Longest frame payload the writer sends.
    max_frame: usize,
}

impl MpscPushSink {
    pub fn new(
        tx: mpsc::Sender<WriterMsg>,
        budget: ByteBudget,
        session: [u8; 32],
        max_frame: usize,
    ) -> Self {
        Self {
            tx,
            budget,
            session,
            max_frame,
        }
    }
}

impl PushSink for MpscPushSink {
    fn prepare_push(&self, frame: Vec<u8>) -> Result<PreparedPush<'_>, PushRejected> {
        // §3.4: prereserve the frame ([4-byte len][payload]) so the writer
        // can call `write_frame_prereserved` directly without a memcpy.
        let value: rmpv::Value = rmp_serde::from_slice(&frame).map_err(|_| PushRejected)?;
        drop(frame);
        let wrapped = rmp_serde::to_vec(&(ROLE_PUSH, value)).map_err(|_| PushRejected)?;
        // The writer would end the connection for it.
        if wrapped.len() > self.max_frame {
            tracing::warn!(len = wrapped.len(), "a push does not fit into one frame");
            return Err(PushRejected);
        }
        // Strict, nonwaiting reservation of the exact framed size, taken
        // BEFORE the length-prefixed allocation so a refusal leaves no
        // buffer behind.
        let Some(guard) = self
            .budget
            .try_acquire_for_session(self.session, 4 + wrapped.len())
        else {
            return Err(PushRejected);
        };
        let Some(buf) = prereserve_frame(&wrapped) else {
            return Err(PushRejected); // guard drops: the bytes return
        };
        drop(wrapped);
        // The reservation and buffer live in `msg` until the closure
        // reserves a queue slot, so a full queue keeps the SAME charge and
        // bytes across retries; success hands both to the writer, and
        // dropping the closure (or teardown dropping a queued message)
        // releases them.
        let mut msg = Some(WriterMsg::Push(buf, guard));
        let tx = &self.tx;
        Ok(Box::new(move || {
            let permit = tx.try_reserve().map_err(|_| PushRejected)?;
            match msg.take() {
                Some(m) => {
                    permit.send(m);
                    Ok(())
                }
                None => Err(PushRejected),
            }
        }))
    }

    fn max_push_bytes(&self) -> Option<usize> {
        Some(self.max_frame.saturating_sub(WRAPPER_BYTES))
    }
}
