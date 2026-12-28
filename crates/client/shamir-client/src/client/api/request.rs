//! Accessors and request helpers of [`Client`].

use std::cell::RefCell;
use std::sync::atomic::Ordering;
use std::sync::Arc;

use tokio::sync::oneshot;
use zeroize::{Zeroize, Zeroizing};

use shamir_connect::common::proof_envelope::{AuthenticatedRequestEnvelope, ProofRequestFrame};
use shamir_connect::common::wire::RotationInProgressPayload;

use shamir_transport_tcp::framing::write_frame_prereserved;

use shamir_query_types::admin::activity::{CancelOutcome, RequestExecId};
use shamir_query_types::batch::{BatchRequest, BatchResponse};
use shamir_query_types::wire::repl::{ReplRequest, ReplResponse};
use shamir_query_types::wire::{CursorId, DbRequest, DbResponse};

use crate::client::api::{decode_db_response_checked, encode_stamped_request_into};
use crate::client::subscription::{SubscriptionHandle, CLIENT_SUB_CHANNEL_CAP};
use crate::client::transport::{await_pending_response, Lifecycle};
use crate::client::{request_deadline, Client};
use crate::error::{ClientError, CloseCause};
use crate::interner_cache::ops::retired_by;
use crate::LostOutcome;

thread_local! {
    /// Card RV-TRANSPORT-TCP-79910BA5: the scratch holds the FRAMED,
    /// secret-bearing request (`[u32 BE len][envelope]`), reused across
    /// calls so the write phase needs no third buffer. `Zeroizing` wipes
    /// the allocation when the buffer is ever dropped; the encode path
    /// additionally zeroizes at the start of every reuse and the
    /// [`ScratchReturn`] guard zeroizes before handing the buffer back.
    static REQ_BUF: RefCell<Zeroizing<Vec<u8>>> =
        RefCell::new(Zeroizing::new(Vec::with_capacity(1024)));
    /// Card RV-TRANSPORT-TCP-79910BA5 (design note): the envelope serializer
    /// borrows the request body (`req: &[u8]`) while writing the envelope
    /// bytes, so the body cannot live in the SAME `Vec` it is being written
    /// into (simultaneous shared+mut borrow of one buffer is unsound).
    /// The body therefore gets its own zeroizing scratch slot; both slots
    /// are taken out (owned) for the duration of the roundtrip and returned
    /// zeroized afterwards — no per-call heap allocation in steady state.
    static REQ_BODY_BUF: RefCell<Zeroizing<Vec<u8>>> =
        RefCell::new(Zeroizing::new(Vec::with_capacity(1024)));
}

/// Which thread-local scratch slot a [`ScratchReturn`] guard hands its
/// buffer back to.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ScratchSlot {
    Framed,
    Body,
}

/// Returns a taken thread-local scratch buffer to its slot (including on
/// early returns), zeroizing it first so no secret bytes ever sit in the
/// slot between requests. Never holds a `RefCell` borrow across `.await`:
/// the guard owns the buffer; the borrow happens only inside `Drop`.
struct ScratchReturn(Option<Zeroizing<Vec<u8>>>, ScratchSlot);

impl Drop for ScratchReturn {
    fn drop(&mut self) {
        if let Some(mut buf) = self.0.take() {
            // `Vec::zeroize` wipes the WHOLE allocation capacity and clears.
            (*buf).zeroize();
            match self.1 {
                ScratchSlot::Framed => REQ_BUF.with(|cell| *cell.borrow_mut() = buf),
                ScratchSlot::Body => REQ_BODY_BUF.with(|cell| *cell.borrow_mut() = buf),
            }
        }
    }
}

#[cfg(test)]
pub(crate) fn request_scratch_len_for_test() -> usize {
    REQ_BUF.with(|cell| cell.borrow().len())
}

#[cfg(test)]
pub(crate) fn fill_request_scratch_capacity_for_test() -> usize {
    REQ_BUF.with(|cell| {
        let mut buf = cell.borrow_mut();
        let len = buf.len();
        let capacity = buf.capacity();
        buf.resize(capacity, 0xA5);
        buf.fill(0xA5);
        buf.truncate(len);
        capacity
    })
}

/// Reads the entire allocation after its bytes have been initialized by the
/// test fill helper.
///
/// # Safety
/// The caller must have initialized every byte up to capacity with
/// `fill_request_scratch_capacity_for_test`, and must ensure no operation has
/// written beyond the original capacity (which could reallocate the buffer).
#[cfg(test)]
pub(crate) unsafe fn request_scratch_capacity_bytes_for_test(expected_capacity: usize) -> Vec<u8> {
    REQ_BUF.with(|cell| {
        let buf = cell.borrow();
        assert_eq!(
            buf.capacity(),
            expected_capacity,
            "scratch capacity changed"
        );
        // SAFETY: upheld by this function's caller: every byte in this allocation
        // was initialized, and no operation wrote beyond its original capacity.
        unsafe { std::slice::from_raw_parts(buf.as_ptr(), buf.capacity()) }.to_vec()
    })
}

#[cfg(test)]
pub(crate) fn request_body_scratch_len_for_test() -> usize {
    REQ_BODY_BUF.with(|cell| cell.borrow().len())
}

#[cfg(test)]
pub(crate) fn request_body_scratch_capacity_for_test() -> usize {
    REQ_BODY_BUF.with(|cell| cell.borrow().capacity())
}

/// Reads the entire BODY-slot allocation (see `REQ_BODY_BUF`) after the
/// [`ScratchReturn`] guard has handed it back: the `zeroize` impl on
/// `Vec` writes every capacity byte (via a full-capacity `set_len`), so the
/// whole allocation is initialized.
///
/// # Safety
/// The caller must have captured the slot's capacity beforehand and must
/// ensure no operation has grown/reallocated the buffer since (the helper
/// asserts the capacity still matches), and that every byte up to capacity
/// is initialized (guaranteed once the slot was written to and returned
/// zeroized by [`ScratchReturn`]).
#[cfg(test)]
pub(crate) unsafe fn request_body_scratch_capacity_bytes_for_test(
    expected_capacity: usize,
) -> Vec<u8> {
    REQ_BODY_BUF.with(|cell| {
        let buf = cell.borrow();
        assert_eq!(
            buf.capacity(),
            expected_capacity,
            "body scratch capacity changed"
        );
        // SAFETY: upheld by this function's caller: every byte in this allocation
        // was initialized, and no operation wrote beyond its original capacity.
        unsafe { std::slice::from_raw_parts(buf.as_ptr(), buf.capacity()) }.to_vec()
    })
}

/// Cancellation-safety guard for a registered pending entry (P0 write-phase):
/// created right after the locked insert; its `Drop` removes the entry IF it
/// is still present — a no-op once the reader resolved/drained it or the
/// request timeout removed it.
struct RegistrationGuard {
    state: Lifecycle,
    rid: u32,
}

impl Drop for RegistrationGuard {
    fn drop(&mut self) {
        self.state.pending.map.remove_sync(&self.rid);
    }
}

/// Cancellation-safety guard for the write phase (P0 C1): armed right after
/// the writer is acquired and the authoritative recheck passed. If the
/// caller's future is DROPPED mid-frame (unexpected cancellation), `Drop`
/// shuts the lifecycle down irreversibly — the connection must never stay
/// reusable after a partially written frame. Every normal exit path defuses
/// the guard first; `Lifecycle::shutdown` is idempotent (first cause wins),
/// so a defused-vs-explicit overlap is harmless.
struct WriteCancelGuard {
    state: Lifecycle,
    cause: std::cell::Cell<Option<CloseCause>>,
}

impl WriteCancelGuard {
    fn new(state: &Lifecycle) -> Self {
        Self {
            state: state.clone(),
            cause: std::cell::Cell::new(Some(CloseCause::Io(Arc::from(
                "write cancelled mid-frame",
            )))),
        }
    }

    /// Normal completion (including the closed_wait branch — the existing
    /// cause wins): prevent the Drop shutdown.
    fn defuse(&self) {
        self.cause.set(None);
    }
}

impl Drop for WriteCancelGuard {
    fn drop(&mut self) {
        if let Some(cause) = self.cause.take() {
            self.state.shutdown(cause);
        }
    }
}

impl Client {
    #[cfg(test)]
    pub(crate) fn request_scratch_len_for_test(&self) -> usize {
        request_scratch_len_for_test()
    }

    #[cfg(test)]
    pub(crate) fn fill_request_scratch_capacity_for_test(&self) -> usize {
        fill_request_scratch_capacity_for_test()
    }

    /// Reads request scratch allocation bytes after the test fill helper ran.
    ///
    /// # Safety
    /// The caller must have initialized all capacity bytes with
    /// `fill_request_scratch_capacity_for_test` and prevent writes past the
    /// original capacity until this read.
    #[cfg(test)]
    pub(crate) unsafe fn request_scratch_capacity_bytes_for_test(
        &self,
        expected_capacity: usize,
    ) -> Vec<u8> {
        // SAFETY: forwarded caller obligations are the helper's safety contract.
        unsafe { request_scratch_capacity_bytes_for_test(expected_capacity) }
    }

    #[cfg(test)]
    pub(crate) fn request_body_scratch_len_for_test(&self) -> usize {
        request_body_scratch_len_for_test()
    }

    #[cfg(test)]
    pub(crate) fn request_body_scratch_capacity_for_test(&self) -> usize {
        request_body_scratch_capacity_for_test()
    }

    /// Reads the BODY scratch slot's whole allocation (zeroized on the fixed
    /// code path).
    ///
    /// # Safety
    /// Same contract as [`request_body_scratch_capacity_bytes_for_test`]: the
    /// caller captured the capacity beforehand and every capacity byte is
    /// initialized (see the free function's `# Safety` section).
    #[cfg(test)]
    pub(crate) unsafe fn request_body_scratch_capacity_bytes_for_test(
        &self,
        expected_capacity: usize,
    ) -> Vec<u8> {
        // SAFETY: forwarded caller obligations are the helper's safety contract.
        unsafe { request_body_scratch_capacity_bytes_for_test(expected_capacity) }
    }

    #[cfg(test)]
    pub(crate) fn set_next_request_id_for_test(&self, id: u32) {
        self.next_request_id.store(id, Ordering::Relaxed);
    }

    /// `SHA256(server_ed25519_pub_key)` — persist this for subsequent
    /// connections via `ConnectOptions.trusted_pin`.
    pub fn server_pub_key_pin(&self) -> [u8; 32] {
        self.pinned_hash
    }

    /// Identity of this session on the server; it survives a reconnect.
    /// Keep it private: it keys the HMAC that confirms destructive operations.
    pub fn session_id(&self) -> [u8; 32] {
        *self.internal_identity
    }

    /// Absolute session expiry (unix nanoseconds).
    pub fn expires_at_ns(&self) -> u64 {
        self.expires_at_ns
    }

    /// Session generation: it grows with every reconnect.
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Query-language major version NEGOTIATED for this connection (#2618):
    /// the highest version both this client's and the server's announced
    /// `[min,max]` ranges support. The server announces its range in every
    /// session grant; a legacy or non-overlapping peer fails the login
    /// instead of being stored here. `0` only for a test client until
    /// `set_server_query_version_for_test` overrides the negotiated value.
    ///
    /// Every version-bearing request body this client builds carries THIS
    /// value, never a compile-time constant.
    pub fn server_query_version(&self) -> u8 {
        self.server_query_version.load(Ordering::Relaxed)
    }

    /// `auth_ok.rotation_in_progress` (spec §6.5), when the server sent one.
    /// Surfaced as a hint when unchanged; a verified changed identity returns
    /// `ClientError::ServerIdentityChanged` with the rotation. The caller must
    /// approve out of band and reconnect with the new pin; no pin is updated.
    pub fn rotation_in_progress(&self) -> Option<&RotationInProgressPayload> {
        self.rotation_in_progress.as_ref()
    }

    /// `auth_ok.kdf_upgrade_required` (spec §13): server asks for a password
    /// change to upgrade the KDF.
    pub fn kdf_upgrade_required(&self) -> bool {
        self.kdf_upgrade_required
    }

    /// Register a subscription and get a handle to receive push frames.
    ///
    /// The caller must have already sent a subscribe request to the server
    /// and obtained the `sub_id`. Push frames arriving for this `sub_id`
    /// will be routed to the returned handle.
    ///
    /// On a closed client, returns an already-ended handle (empty stream,
    /// [`SubscriptionHandle::termination`] carrying the close cause).
    pub fn subscribe_push(&self, sub_id: u64) -> SubscriptionHandle {
        let (tx, rx) = tokio::sync::mpsc::channel(CLIENT_SUB_CHANNEL_CAP);
        let (term_tx, term_rx) = tokio::sync::oneshot::channel();
        let _ = self.state.subs.register(sub_id, tx.clone(), term_tx);
        SubscriptionHandle::new(sub_id, rx, tx.downgrade(), self.state.subs.clone(), term_rx)
    }

    /// Health check.
    pub async fn ping(&self) -> Result<(), ClientError> {
        match self.roundtrip(&DbRequest::Ping).await? {
            DbResponse::Pong => Ok(()),
            _ => Err(ClientError::Protocol("expected Pong response".into())),
        }
    }

    /// Execute a [`BatchRequest`] against the named database.
    ///
    /// §B3: the ambient interner epoch-delta channel is tombstoned on the
    /// numeric wire — the client neither advertises `interner_epochs`
    /// (BatchRequest.11) nor merges `interner_delta` (BatchResponse.6);
    /// interner ids reach the cache only through the explicit
    /// dump/refresh/touch operations.
    pub async fn execute(
        &self,
        db: &str,
        batch: BatchRequest,
    ) -> Result<BatchResponse, ClientError> {
        self.execute_with_grants(db, batch).await.map(|(r, _)| r)
    }
}

impl Client {
    /// Replication pull-API (REPLICATION §5.1/§5.2/§5.4). Sends a
    /// [`DbRequest::Repl`] carrying a [`ReplRequest`] (`Hello` or `Pull`) and
    /// returns the matched [`ReplResponse`].
    ///
    /// This is the thin wire entry point used by the wire-side
    /// `ReplSource` implementation (R1-c) and by external CDC consumers that
    /// speak the privileged replication protocol. The caller must hold a
    /// session with the `replicator` role (or be a superuser) — the server
    /// enforces this inside `handle_repl` and returns
    /// `ReplResponse::Error { code: "bad_role" }` otherwise.
    pub async fn repl(&self, req: ReplRequest) -> Result<ReplResponse, ClientError> {
        match self.roundtrip(&DbRequest::Repl(req)).await? {
            DbResponse::Repl(r) => Ok(r),
            _ => Err(ClientError::Protocol("expected Repl response".into())),
        }
    }

    /// Open a server-side cursor (FG-5a/FG-5b) over `query` and return an
    /// idiomatic [`futures::Stream`] of records — see
    /// [`crate::cursor_stream::CursorStream`] for the full contract
    /// (pagination, error propagation, and the cleanup tradeoff around
    /// dropping the stream without calling `close()`).
    /// `scopes` is the mandatory §B.6 scope fence (repo name + the
    /// server-issued 16-byte dictionary incarnation). OWNER DECISION
    /// pending: the client has no plumbing to learn the incarnation from
    /// the dictionary-dump reply, so — consistently with
    /// [`crate::cursor_stream::CursorStream`] — the caller supplies the
    /// scope table explicitly.
    pub fn stream_cursor<'a>(
        &'a self,
        db: &str,
        query: shamir_query_types::read::ReadQuery,
        page_size: u32,
        scopes: Vec<shamir_query_types::read::ScopeTable>,
    ) -> crate::cursor_stream::CursorStream<'a> {
        crate::cursor_stream::CursorStream::new(self, db, query, page_size, scopes)
    }

    /// Poll a DDL operation's status by its operation ID.
    ///
    /// Returns the full `DdlOpStatus` if found, `None` if the operation is unknown
    /// (GC'd, never existed, or a pre-RFC op that had no op_id). Unsupported
    /// operations and other server errors are returned as [`ClientError::Db`].
    ///
    /// This is the mechanism that allows a client to learn whether a crashed-and-recovered
    /// DDL op actually completed after a server restart.
    pub async fn get_ddl_op_status(
        &self,
        db: &str,
        repo: &str,
        table: &str,
        op_id: &str,
    ) -> Result<Option<shamir_query_types::read::DdlOpStatus>, ClientError> {
        let req = DbRequest::GetDdlOpStatus {
            db: db.to_string(),
            repo: repo.to_string(),
            table: table.to_string(),
            op_id: op_id.to_string(),
        };
        match self.roundtrip(&req).await? {
            DbResponse::DdlOpStatus { status } => Ok(status),
            _ => Err(ClientError::Protocol(
                "expected DdlOpStatus response".into(),
            )),
        }
    }

    /// Test-only seam (P0 C1 write-phase): take and HOLD the write mutex so
    /// a spawned request parks on writer acquisition. The test drops the
    /// returned guard to release the writer.
    #[cfg(test)]
    pub(crate) async fn hold_writer_for_test(
        &self,
    ) -> tokio::sync::MutexGuard<'_, crate::client::transport::WriteSink> {
        self.write.lock().await
    }

    /// Send a request and route the response via the rid-demux pending map.
    ///
    /// 1. Allocate rid and register the oneshot **before** writing (no race
    ///    with a fast server response).
    /// 2. Take the write mutex only for the duration of `write_frame`.
    /// 3. Await the oneshot; the reader task delivers the result.
    ///
    /// `pub(crate)` (rather than private) so sibling modules — e.g.
    /// `cursor_stream`'s `CursorStream` — can drive their own
    /// request/response cycles without duplicating this primitive.
    pub(crate) async fn roundtrip(&self, req: &DbRequest) -> Result<DbResponse, ClientError> {
        self.roundtrip_with_grants(req)
            .await
            .map(|(response, _)| response)
    }

    /// Same request path as [`Self::roundtrip`], additionally carrying the
    /// checked subscription grant slots; rolls back dropped transaction
    /// scopes first.
    pub(crate) async fn roundtrip_with_grants(
        &self,
        req: &DbRequest,
    ) -> Result<(DbResponse, Vec<crate::client::subscription::CheckedSlot>), ClientError> {
        if !self.abandoned.is_empty() {
            // Boxed to keep every request future small.
            Box::pin(self.roll_back_abandoned()).await;
        }
        self.send_with_grants(req).await
    }

    /// One request and its reply, with the CHECKED subscription grant slots
    /// (designated alias + exact unsigned ids) the reply passed. The ids come
    /// from the typed grant, never from the lossy named projection.
    ///
    /// The one path of every request: what its DDL retires is discarded, and a
    /// lost reply says whether a write may be behind it.
    pub(crate) async fn send_with_grants(
        &self,
        req: &DbRequest,
    ) -> Result<(DbResponse, Vec<crate::client::subscription::CheckedSlot>), ClientError> {
        self.check_declared(req)?;
        let retired = retired_by(req);
        let reply = self.exchange_with_grants(req).await;
        // Whatever the outcome, names of a dropped repo must not be reused.
        self.forget_retired(&retired);
        reply.map_err(|error| error.of_request(req))
    }

    /// The exchange of [`Self::send_with_grants`].
    async fn exchange_with_grants(
        &self,
        req: &DbRequest,
    ) -> Result<(DbResponse, Vec<crate::client::subscription::CheckedSlot>), ClientError> {
        // Request-directed subscription expectations are captured from the
        // EXECUTED request before it is sent, so the reply's designated
        // value slots can be checked against the actual ops (never the
        // last reply or a wire-shape search).
        let expected_slots = crate::client::subscription::expected_slots(req);
        // FAST PATH ONLY: `closed_hint` is not authoritative; the locked
        // recheck below is the authoritative closed check.
        if self.state.closed_hint.load(Ordering::Acquire) {
            return Err(ClientError::ConnectionClosed(
                self.state.cause().unwrap_or(CloseCause::ReaderCancelled),
                LostOutcome::NothingApplied,
            ));
        }
        #[cfg(test)]
        if let Some(hook) = &self.hooks.after_fast_check {
            hook.fire().await;
        }

        // T-cl-1 + RV-CLIENT-E16A04E5 + RV-CLIENT-35A189A9 +
        // RV-TRANSPORT-TCP-79910BA5: thread-local ZEROIZING scratch slots for
        // request serialisation, reused across calls. Both buffers are taken
        // OUT of their `RefCell` slots (borrow released before any `.await`;
        // owning them across await is fine) and the request body encodes into
        // the body slot via the typed-source `encode_stamped_request_into`
        // helper; the proof frame carries one owned copy of that body. The
        // `ScratchReturn` guards zeroize and restore the slots on every
        // exit path (including cancellation) after the write phase ends.
        let rid =
            match self
                .next_request_id
                .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
            {
                Ok(id) => id,
                Err(_) => {
                    self.state.shutdown(CloseCause::RequestIdExhausted);
                    return Err(ClientError::ConnectionClosed(
                        self.state.cause().unwrap_or(CloseCause::RequestIdExhausted),
                        LostOutcome::NothingApplied,
                    ));
                }
            };
        let mut framed_return = ScratchReturn(None, ScratchSlot::Framed);
        let mut body_return = ScratchReturn(None, ScratchSlot::Body);
        let encode_result: Result<(), ClientError> = {
            // Take BOTH scratch buffers out of their slots (the `RefCell`
            // borrow ends immediately — no borrow crosses the `.await`s
            // below; owning the buffers across await is fine). The
            // [`ScratchReturn`] guards zeroize and return them on every exit
            // path, including after the write phase and on cancellation.
            framed_return.0 = Some(REQ_BUF.with(|cell| std::mem::take(&mut *cell.borrow_mut())));
            body_return.0 = Some(REQ_BODY_BUF.with(|cell| std::mem::take(&mut *cell.borrow_mut())));
            let body = body_return
                .0
                .as_mut()
                .expect("body scratch taken from slot");
            let body_vec: &mut Vec<u8> = &mut *body;
            // Zeroize-on-reuse: wipe whatever the previous request left.
            body_vec.zeroize();
            // Encode the body once using the numeric wire codec.
            let body_encoded =
                encode_stamped_request_into(body_vec, req, u32::from(self.server_query_version()));
            // The `ScratchReturn` guards zeroize the partial output before
            // the slot is refilled (35A189A9 contract).
            body_encoded?;
            Ok(())
        };
        encode_result?;

        // Register BEFORE writing — avoid a race where the server sends the
        // response before we reach the oneshot registration. Close-vs-register
        // without a client-side mutex (RV-CLIENT-B80C0D09): shutdown publishes the
        // cause BEFORE draining, so an insert that landed before the drain
        // is resolved by it; an insert that lands after the drain re-reads
        // the cause and unwinds its own entry (P0 RV-CLIENT-B42B8576).
        let (tx, rx) = oneshot::channel();
        let registration_guard = {
            let reg = &self.state.pending;
            if let Some(cause) = reg.closed.cause() {
                return Err(ClientError::ConnectionClosed(
                    cause,
                    LostOutcome::NothingApplied,
                ));
            }
            if reg.map.insert_sync(rid, tx).is_err() {
                self.state
                    .shutdown(CloseCause::Protocol(Arc::from("request id collision")));
                return Err(ClientError::ConnectionClosed(
                    self.state.cause().unwrap_or(CloseCause::ReaderCancelled),
                    LostOutcome::NothingApplied,
                ));
            }
            // Close-vs-register recheck: an insert that landed after
            // shutdown's drain must not strand a waiter — remove our entry
            // and fail with the published cause.
            if let Some(cause) = reg.closed.cause() {
                reg.map.remove_sync(&rid);
                return Err(ClientError::ConnectionClosed(
                    cause,
                    LostOutcome::NothingApplied,
                ));
            }
            RegistrationGuard {
                state: self.state.clone(),
                rid,
            }
        };
        #[cfg(test)]
        if let Some(hook) = &self.hooks.after_register {
            hook.fire().await;
        }

        // Send the request. Writer acquisition and the write itself are BOTH
        // raced against closure (watch channel), so a shutdown while we are
        // blocked on either unblocks us instead of hanging (P0 write-phase).
        let write_result = {
            let mut write = tokio::select! {
                w = self.write.lock() => w,
                cause = self.state.closed_wait() => {
                    return Err(ClientError::ConnectionClosed(cause, LostOutcome::NothingApplied));
                }
            };
            // Authoritative recheck AFTER acquiring the writer: the fast
            // path above is only a hint.
            if let Some(cause) = self.state.pending.closed.cause() {
                return Err(ClientError::ConnectionClosed(
                    cause,
                    LostOutcome::NothingApplied,
                ));
            }
            // Claim the next request-direction sequence number (spec
            // proof-envelope §): exhaustion is an unrecoverable protocol
            // state — shut the connection down with a typed cause.
            let sequence = match self.sequence.claim() {
                Some(sequence) => sequence,
                None => {
                    self.state.shutdown(CloseCause::SequenceExhausted);
                    return Err(ClientError::ConnectionClosed(
                        self.state.cause().unwrap_or(CloseCause::SequenceExhausted),
                        LostOutcome::NothingApplied,
                    ));
                }
            };
            let body_slice = body_return
                .0
                .as_ref()
                .expect("body scratch in flight")
                .as_slice();
            // Sign the proof-bearing request frame over the encoded body.
            let envelope = AuthenticatedRequestEnvelope {
                handle_digest: self.handle_digest,
                generation: self.generation,
                connection_nonce: *self.connection_nonce,
                generation_nonce: *self.generation_nonce,
                sequence,
                request_id: Some(rid),
                body: body_slice.to_vec(),
            };
            let proof_frame = match ProofRequestFrame::sign(envelope, self.holder.as_ref()) {
                Ok(frame) => frame,
                Err(error) => {
                    self.state
                        .shutdown(CloseCause::Protocol(Arc::from("proof frame encode")));
                    return Err(ClientError::Protocol(format!(
                        "proof frame encode: {error}"
                    )));
                }
            };
            let mut frame_bytes = match proof_frame.to_msgpack() {
                Ok(bytes) => bytes,
                Err(error) => {
                    self.state
                        .shutdown(CloseCause::Protocol(Arc::from("proof frame encode")));
                    return Err(ClientError::Protocol(format!(
                        "proof frame encode: {error}"
                    )));
                }
            };
            let framed_vec = framed_return
                .0
                .as_mut()
                .expect("framed scratch taken from slot");
            framed_vec.zeroize();
            // Reserve the frame-length prefix as placeholders; patched in
            // place below once the frame size is known (no third buffer,
            // card RV-TRANSPORT-TCP-79910BA5).
            framed_vec.extend_from_slice(&[0u8; 4]);
            framed_vec.extend_from_slice(&frame_bytes);
            frame_bytes.zeroize();
            let len = (framed_vec.len() - 4) as u32;
            let len = len.to_be_bytes();
            framed_vec[0..4].copy_from_slice(&len);
            #[cfg(test)]
            if let Some(hook) = &self.hooks.after_writer_acquired {
                hook.fire().await;
            }
            // Mid-frame cancellation safety: only an UNEXPECTED drop of this
            // future leaves the guard armed — every resolved arm defuses it.
            let cancel_guard = WriteCancelGuard::new(&self.state);
            let framed = framed_return
                .0
                .as_deref()
                .expect("framed scratch in flight during write");
            tokio::select! {
                // Biased: a pending closure beats a write onto a dying
                // connection, so a released hook never emits wire bytes.
                biased;
                cause = self.state.closed_wait() => {
                    cancel_guard.defuse();
                    drop(write);
                    // The frame may be partly out.
                    return Err(ClientError::ConnectionClosed(cause, LostOutcome::Unknown));
                }
                r = write_frame_prereserved(&mut *write, framed) => {
                    // On Err the shared shutdown(Io) below runs with the real
                    // transport cause — the guard must not double-close.
                    cancel_guard.defuse();
                    r.map(|_| ())
                }
            }
        };
        // RV-CLIENT-E16A04E5-D: the write phase is over — release BOTH
        // scratch buffers NOW, BEFORE any response await. Their `Drop`
        // zeroizes full capacity and restores the thread-local slots, so a
        // concurrent in-flight request on the same thread can reuse them
        // (zero-alloc multiplexing) and the secret-bearing request body does
        // not stay live (unwiped, outside the slot) through the whole
        // response wait. The early-return arm inside the `select!` above
        // already dropped the guards by returning; do not move this scope
        // earlier — the write needs the framed borrow.
        drop(framed_return);
        drop(body_return);
        if let Err(e) = write_result {
            // Real transport failure: run the shared shutdown FIRST (so the
            // lifecycle records the Io cause and drains all waiters), then
            // remove OUR entry. If it is already gone, the drain resolved it
            // — surface the drained result; otherwise the transport error.
            let cause = CloseCause::Io(Arc::from(format!("send: {e}")));
            self.state.shutdown(cause);
            let removed = self.state.pending.map.remove_sync(&rid).map(|(_, tx)| tx);
            if removed.is_none() {
                let payload = await_pending_response(rx, None, &self.state, rid).await?;
                if let DbRequest::Execute { batch, .. } | DbRequest::TxExecute { batch, .. } = req {
                    crate::client::api::validate_records_for_ops(&payload, batch)?;
                }
                let (response, grants) = decode_db_response_checked(&payload, &expected_slots)?;
                return Ok((crate::visibility::map_response(response)?, grants));
            }
            return Err(ClientError::transport("send", e));
        }

        // Await our oneshot.  The reader task delivers Ok(payload) or Err.
        // Bound the wait: a server that accepts the connection but never
        // answers this rid must not hang the caller forever.
        let deadline = request_deadline(self.request_timeout, req);
        let payload = await_pending_response(rx, deadline, &self.state, rid).await?;

        drop(registration_guard);
        if let DbRequest::Execute { batch, .. } | DbRequest::TxExecute { batch, .. } = req {
            crate::client::api::validate_records_for_ops(&payload, batch)?;
        }
        let (response, grants) = decode_db_response_checked(&payload, &expected_slots)?;
        Ok((crate::visibility::map_response(response)?, grants))
    }

    /// Read-only operator activity view (release-1 R4b step 1).
    ///
    /// Sends the typed `shamir_query_types::batch::BatchOp::ListActivity`
    /// operation as the sole
    /// entry of a standalone nontransactional batch; the server answers
    /// with the dedicated typed page `ActivityPage` wrapped in the
    /// top-level `DbResponse::ActivityPage` (NOT a `Batch`), returned
    /// here unwrapped. Request rows of the page carry an OPTIONAL
    /// `session_handle` (`None` when the batch was admitted without a
    /// resolvable session; omitted on the wire). This drives the raw
    /// `roundtrip` primitive directly instead of going through
    /// [`Client::execute`]. Authorization is server-side:
    /// `scope: Own` is open to any authenticated user, `scope: All`
    /// requires the `ActivityView` resource with `Action::Manage`.
    pub async fn list_activity(
        &self,
        db: &str,
        request: shamir_query_types::admin::activity::ListActivityReq,
    ) -> Result<shamir_query_types::admin::activity::ActivityPage, ClientError> {
        let mut batch = shamir_query_builder::batch::Batch::new();
        batch.op(
            "list_activity",
            shamir_query_builder::wire::admin::list_activity(request),
        );
        let batch = batch
            .try_build()
            .map_err(crate::error::client_batch_error)?;
        match self
            .roundtrip(&DbRequest::Execute {
                query_version: u32::from(self.server_query_version()),
                db: db.to_string(),
                batch,
            })
            .await?
        {
            DbResponse::ActivityPage { page } => Ok(page),
            _ => Err(ClientError::Protocol(
                "expected ActivityPage response".into(),
            )),
        }
    }

    /// Read-only per-shape statistics for one repository (release-1 R4b
    /// step 4).
    ///
    /// Sends the typed
    /// `shamir_query_types::batch::BatchOp::ListShapeStats` operation as
    /// the sole entry of a standalone nontransactional batch; the server
    /// answers with the dedicated typed page `ShapeStatsPage` wrapped in
    /// the top-level `DbResponse::ShapeStatsPage` (NOT a `Batch`), returned
    /// here unwrapped. Authorization is server-side: the `ActivityView`
    /// resource with `Action::Manage` is required. The page carries shape-key hashes and
    /// counters only — never literals, field names, table names or
    /// identities.
    pub async fn list_shape_stats(
        &self,
        db: &str,
        request: shamir_query_types::admin::shape_stats::ListShapeStatsReq,
    ) -> Result<shamir_query_types::admin::shape_stats::ShapeStatsPage, ClientError> {
        let mut batch = shamir_query_builder::batch::Batch::new();
        batch.op(
            "list_shape_stats",
            shamir_query_builder::wire::admin::list_shape_stats(request),
        );
        let batch = batch
            .try_build()
            .map_err(crate::error::client_batch_error)?;
        match self
            .roundtrip(&DbRequest::Execute {
                query_version: u32::from(self.server_query_version()),
                db: db.to_string(),
                batch,
            })
            .await?
        {
            DbResponse::ShapeStatsPage { page } => Ok(page),
            _ => Err(ClientError::Protocol(
                "expected ShapeStatsPage response".into(),
            )),
        }
    }

    /// Wipe one repository's query-shape statistics registry (release-1 R4b
    /// step 4).
    ///
    /// Sends the typed
    /// `shamir_query_types::batch::BatchOp::ResetShapeStats` operation as
    /// the sole entry of a standalone nontransactional batch; the server
    /// answers with `DbResponse::ShapeStatsReset`, mapped to `Ok(())` here.
    /// Authorization is server-side: the `ActivityView` resource with
    /// `Action::Manage` is required. The reset wipes the repository's
    /// registry, including the `(other)` fold row, and is audited.
    pub async fn reset_shape_stats(
        &self,
        db: &str,
        request: shamir_query_types::admin::shape_stats::ResetShapeStatsReq,
    ) -> Result<(), ClientError> {
        let mut batch = shamir_query_builder::batch::Batch::new();
        batch.op(
            "reset_shape_stats",
            shamir_query_builder::wire::admin::reset_shape_stats(request),
        );
        let batch = batch
            .try_build()
            .map_err(crate::error::client_batch_error)?;
        match self
            .roundtrip(&DbRequest::Execute {
                query_version: u32::from(self.server_query_version()),
                db: db.to_string(),
                batch,
            })
            .await?
        {
            DbResponse::ShapeStatsReset => Ok(()),
            _ => Err(ClientError::Protocol(
                "expected ShapeStatsReset response".into(),
            )),
        }
    }

    /// Attempt to cancel a batch by its server-minted execution id.
    ///
    /// Use a separate SCRAM connection to avoid transport backpressure: when all
    /// 32 in-flight permits are occupied by slow requests, the reader cannot
    /// admit the cancel until one returns. Dispatch itself is concurrent (one
    /// task per admitted request), so a parked request does not block a cancel
    /// on the same connection. The outcome describes the cancellation attempt,
    /// not the target's reply.
    pub async fn cancel_request(
        &self,
        db: &str,
        id: RequestExecId,
    ) -> Result<CancelOutcome, ClientError> {
        let mut batch = shamir_query_builder::batch::Batch::new();
        batch.op("cancel_request", shamir_query_builder::cancel_request(id));
        let batch = batch
            .try_build()
            .map_err(crate::error::client_batch_error)?;
        match self
            .roundtrip(&DbRequest::Execute {
                query_version: u32::from(self.server_query_version()),
                db: db.to_string(),
                batch,
            })
            .await?
        {
            DbResponse::CancelOutcome { outcome } => Ok(outcome),
            _ => Err(ClientError::Protocol(
                "expected CancelOutcome response".into(),
            )),
        }
    }

    /// Cancel an open interactive transaction by its handle.
    ///
    /// An idle transaction can be cancelled on its owning connection: a cancel
    /// does not occupy a handler per-session request slot, but it still needs a
    /// transport permit, and dispatch is concurrent. Use a separate SCRAM
    /// connection when the owning connection has all 32 in-flight permits
    /// occupied — the reader cannot admit the cancel until a permit frees. The
    /// outcome describes the cancellation attempt, not the transaction's later
    /// reply.
    pub async fn cancel_tx(&self, db: &str, tx_handle: u64) -> Result<CancelOutcome, ClientError> {
        let mut batch = shamir_query_builder::batch::Batch::new();
        batch.op("cancel_tx", shamir_query_builder::cancel_tx(tx_handle));
        let batch = batch
            .try_build()
            .map_err(crate::error::client_batch_error)?;
        match self
            .roundtrip(&DbRequest::Execute {
                query_version: u32::from(self.server_query_version()),
                db: db.to_string(),
                batch,
            })
            .await?
        {
            DbResponse::CancelOutcome { outcome } => Ok(outcome),
            _ => Err(ClientError::Protocol(
                "expected CancelOutcome response".into(),
            )),
        }
    }

    /// Cancel another session's result cursor (operator surface).
    ///
    /// The session-scoped `DbRequest::CancelCursor` is unchanged.
    pub async fn cancel_cursor_admin(
        &self,
        db: &str,
        cursor_id: CursorId,
    ) -> Result<CancelOutcome, ClientError> {
        let mut batch = shamir_query_builder::batch::Batch::new();
        batch.op(
            "cancel_cursor_admin",
            shamir_query_builder::cancel_cursor_admin(cursor_id),
        );
        let batch = batch
            .try_build()
            .map_err(crate::error::client_batch_error)?;
        match self
            .roundtrip(&DbRequest::Execute {
                query_version: u32::from(self.server_query_version()),
                db: db.to_string(),
                batch,
            })
            .await?
        {
            DbResponse::CancelOutcome { outcome } => Ok(outcome),
            _ => Err(ClientError::Protocol(
                "expected CancelOutcome response".into(),
            )),
        }
    }

    /// Typed exact-key point read (admin-shell PR3, P2).
    ///
    /// NOT a `BatchOp` and NOT a
    /// cursor: the server applies the `Database` `Read` THEN `Table`
    /// `Read` ACLs (ancestor check before any lookup), the batch-path
    /// repository quarantine, the typed-key size cap and the existing
    /// result-size / in-flight response controls, then answers with the
    /// one record or a typed `not_found` refusal. A malformed key is a
    /// typed refusal, never a panic and never a scan. `incarnation` is
    /// the server-issued 16-byte dictionary incarnation for `repo` (the
    /// §B.6 scope fence); the client has no plumbing to learn it
    /// (OWNER DECISION pending), so the caller supplies it.
    pub async fn get_record(
        &self,
        db: &str,
        repo: &str,
        table: &str,
        key: shamir_types::types::record_id::RecordId,
        incarnation: [u8; 16],
    ) -> Result<shamir_query_types::read::QueryRecord, ClientError> {
        let req = shamir_query_builder::wire::admin::get_record(db, repo, table, key, incarnation);
        match self.roundtrip(&req).await? {
            DbResponse::Record { record } => Ok(record),
            _ => Err(ClientError::Protocol("expected Record response".into())),
        }
    }
}

mod call_result;
mod execute;
pub(super) mod execute_slot_check;
#[cfg(test)]
mod execute_slot_check_tests;
pub(super) mod grant_projection;
#[cfg(test)]
mod hostile_input;
pub(super) mod replication_status_slot;
