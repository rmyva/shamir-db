use shamir_connect::common::envelope::ROLE_PUSH;
use shamir_connect::server::conn_services::{PushRejected, PushSink};
use tokio::sync::mpsc;

use crate::byte_budget::ByteBudget;
use crate::connection::request_loop::{prereserve_frame, WriterMsg};

/// Adapts the writer's mpsc channel into a [`PushSink`] for subscription bridges.
///
/// Every push reserves its exact framed bytes (4-byte length prefix
/// included) against the connection's shared response budget, under the
/// SAME session key and reply-budget share as replies (RI-15). A refusal —
/// the cap or the session's share is spent — is the existing bridge
/// back-pressure ([`PushRejected`]); it never waits, and the frame is
/// never queued. The reservation rides inside the queued
/// [`WriterMsg::Push`] and is released by the writer after the awaited
/// write; teardown drops queued messages whole, releasing their bytes.
pub(crate) struct MpscPushSink {
    tx: mpsc::Sender<WriterMsg>,
    budget: ByteBudget,
    session: [u8; 32],
}

impl MpscPushSink {
    pub fn new(tx: mpsc::Sender<WriterMsg>, budget: ByteBudget, session: [u8; 32]) -> Self {
        Self {
            tx,
            budget,
            session,
        }
    }
}

impl PushSink for MpscPushSink {
    fn try_push(&self, frame: Vec<u8>) -> Result<(), PushRejected> {
        // §3.4: prereserve the frame ([4-byte len][payload]) so the writer
        // can call `write_frame_prereserved` directly without a memcpy.
        let value: rmpv::Value = rmp_serde::from_slice(&frame).map_err(|_| PushRejected)?;
        let wrapped = rmp_serde::to_vec(&(ROLE_PUSH, value)).map_err(|_| PushRejected)?;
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
        // Full or closed: dropping the message drops its guard, giving the
        // reserved bytes back.
        self.tx
            .try_send(WriterMsg::Push(buf, guard))
            .map_err(|_| PushRejected)
    }
}
