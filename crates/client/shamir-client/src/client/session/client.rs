//! The [`Client`] type and its shared construction path.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use zeroize::Zeroizing;

use shamir_connect::common::credential::HolderSigner;
use shamir_connect::common::handle::{HandleDigest, SessionHandle};
use shamir_connect::common::proof_envelope::SequenceClaimer;
use shamir_connect::common::wire::RotationInProgressPayload;
use shamir_query_builder::wire::admin::logout;

use crate::client::subscription::{keepalive_task, note_send, PingLink, DEFAULT_KEEPALIVE};
use crate::client::transport::{
    reader_task, ChannelBinding, Lifecycle, LifecycleHooks, ShutdownGuard, WriteSink,
};
use crate::error::CloseCause;
use crate::interner_cache::{DictionaryCache, InternerCacheRegistry};
use crate::visibility::AbandonedTransactions;

/// How long `close` waits for the rollback of dropped transactions, and then
/// for the server to end the session.
const CLOSE_BUDGET: Duration = Duration::from_secs(5);

/// Session metadata shared by every client-construction path; consumed by
/// [`Client::assemble`].
pub(crate) struct SessionMeta {
    pub(crate) internal_identity: [u8; 32],
    pub(crate) handle: [u8; 32],
    pub(crate) generation: u64,
    pub(crate) generation_nonce: [u8; 32],
    pub(crate) connection_nonce: [u8; 32],
    pub(crate) holder: Arc<HolderSigner>,
    pub(crate) pinned_hash: [u8; 32],
    pub(crate) expires_at_ns: u64,
    pub(crate) server_query_version: u8,
    pub(crate) request_timeout: Option<std::time::Duration>,
    pub(crate) rotation_in_progress: Option<RotationInProgressPayload>,
    pub(crate) kdf_upgrade_required: bool,
    /// FK1-D §4: repo dictionaries delivered at this authorization.
    pub(crate) dictionaries: Vec<shamir_connect::common::wire::RepoDictionarySnapshot>,
    pub(crate) server_identity_version: u64,
    pub(crate) origin: Option<String>,
    /// Channel binding of the connection that opened this session.
    pub(crate) binding: ChannelBinding,
    /// Canonical account name of the primary login; a reconnect keeps it.
    pub(crate) account: Option<String>,
    /// Set by `logout`; shared by the session and every state exported of it.
    pub(crate) ended: Arc<AtomicBool>,
}

/// Connected, authenticated client.
///
/// Concurrent calls to `execute`/`ping`/`create_scram_user` are fully
/// supported: multiple requests can be in flight simultaneously on the same
/// connection.  The server may send responses in any order (completion order,
/// not send order); a background reader task correlates each response to its
/// caller via the `rid` (request-id) field of the wire envelopes.
///
/// Each public method registers a `oneshot` receiver in the pending map
/// **before** writing to the socket (avoiding a race with a very fast server),
/// then awaits its own channel independently.
pub struct Client {
    /// `Some` until the terminal transition releases the transport: the
    /// write releaser (see [`Self::assemble`]) takes the sink so the TCP
    /// stream closes even while the client object itself lives on.
    pub(in crate::client) write: Arc<tokio::sync::Mutex<Option<WriteSink>>>,
    pub(in crate::client) internal_identity: Zeroizing<[u8; 32]>,
    pub(in crate::client) handle: Zeroizing<[u8; 32]>,
    pub(in crate::client) handle_digest: HandleDigest,
    pub(in crate::client) generation: u64,
    pub(in crate::client) generation_nonce: Zeroizing<[u8; 32]>,
    pub(in crate::client) connection_nonce: Zeroizing<[u8; 32]>,
    pub(in crate::client) holder: Arc<HolderSigner>,
    pub(in crate::client) sequence: Arc<SequenceClaimer>,
    pub(in crate::client) pinned_hash: [u8; 32],
    pub(in crate::client) expires_at_ns: u64,
    pub(in crate::client) next_request_id: Arc<AtomicU32>,
    /// Milliseconds on the keepalive monotonic clock of the last successful
    /// send (see `subscription::keepalive`); the quiet period counts from it.
    pub(in crate::client) last_send: Arc<AtomicU64>,
    /// The ONE closeable lifecycle state: pending-request registry,
    /// subscription registry (+ early buffer) and the `closed_hint` fast
    /// path. See `transport::Lifecycle`.
    pub(in crate::client) state: Lifecycle,
    /// §B21: JoinHandle is stored so we can abort on close/drop.
    pub(in crate::client) reader_handle: Option<JoinHandle<()>>,
    /// Per-`(db, repo)` interner field-map cache (Stage 5 minimal). Lock-free
    /// registry; populated lazily by `dump_repo`/`touch_fields`. Ids come ONLY
    /// from server `interner_dump`/`interner_touch` responses.
    pub(crate) interner_cache: Arc<InternerCacheRegistry>,
    /// FK1-D §4: dictionaries delivered at authorization, keyed
    /// `(database, repo)`. Built once in [`Self::assemble`]; never mutated.
    pub(in crate::client) dictionary_cache: Arc<DictionaryCache>,
    /// Max query-language version advertised by the server in `auth_ok`. `0`
    /// when the server did not send the field (pre-v2 server). Set once on
    /// connect; never mutated afterward.
    pub(in crate::client) server_query_version: AtomicU8,
    /// [`crate::client::ConnectOptions::request_timeout`] as given; each
    /// request's deadline is [`crate::client::request_deadline`] of it.
    pub(in crate::client) request_timeout: Option<std::time::Duration>,
    /// `auth_ok` orphan-recovery hint (spec §6.5). A changed pin fails closed;
    /// a verified pending rotation rides on `ServerIdentityChanged` for
    /// caller-approved, out-of-band persistence and reconnect.
    pub(in crate::client) rotation_in_progress: Option<RotationInProgressPayload>,
    /// `auth_ok` KDF-upgrade request (spec §13).
    pub(in crate::client) kdf_upgrade_required: bool,
    pub(in crate::client) server_identity_version: u64,
    pub(in crate::client) origin: Option<String>,
    /// Canonical account name of the primary login, kept across reconnects.
    /// Signed into key enrollments and password changes.
    pub(in crate::client) account: Option<String>,
    /// Channel binding of this connection.
    pub(in crate::client) binding: ChannelBinding,
    /// Dropped transaction scopes awaiting rollback.
    pub(crate) abandoned: AbandonedTransactions,
    /// Whether `close` ends the session: not once it was handed to a
    /// reconnect, or ended already.
    pub(in crate::client) ends_on_close: AtomicBool,
    pub(in crate::client) ended: Arc<AtomicBool>,
    /// Quiet time before the client pings by itself; see [`Client::set_keepalive`].
    keepalive: watch::Sender<Option<Duration>>,
    keepalive_handle: Option<JoinHandle<()>>,
    /// Releases the transport at the terminal transition; aborted by `shut`
    /// and `Drop` (they own the teardown then).
    write_releaser: Option<JoinHandle<()>>,
    /// Test-only lifecycle hooks (P0 C1). The type is zero-sized in
    /// production; the fields (and this field's readers) are test-only.
    #[cfg(test)]
    pub(in crate::client) hooks: LifecycleHooks,
}

impl Client {
    /// Shared finalisation for every construction path (TCP, IPC, tests):
    /// builds the lifecycle state, spawns the reader task with its shutdown
    /// guard, and assembles the [`Client`].
    pub(crate) fn assemble<R>(
        reader: R,
        write_sink: WriteSink,
        meta: SessionMeta,
        hooks: LifecycleHooks,
    ) -> Self
    where
        R: tokio::io::AsyncRead + Unpin + Send + 'static,
    {
        let state = Lifecycle::new();
        // §B21: store JoinHandle — never drop silently. The shutdown guard
        // is constructed BEFORE the task can be spawned (or dropped
        // unpolled): every exit path of `reader_task` — including
        // cancellation before the first poll — closes the lifecycle.
        let guard = ShutdownGuard::new(state.clone());
        let reader_handle = tokio::spawn(reader_task(reader, state.clone(), guard, hooks.clone()));

        // FK1-D §4: build the dictionary cache from the delivered snapshots
        // BEFORE `Self` construction. Invalid snapshots are refused by the
        // wire codec at decode time, so `apply_snapshots` errors here are
        // unreachable; the cache is built from what decoded successfully.
        let dictionary_cache = {
            let cache = DictionaryCache::new();
            let _ = cache.apply_snapshots(&meta.dictionaries);
            Arc::new(cache)
        };

        let handle = Zeroizing::new(meta.handle);
        let handle_digest = SessionHandle::from_bytes(*handle).digest();
        let write = Arc::new(tokio::sync::Mutex::new(Some(write_sink)));
        let sequence = Arc::new(SequenceClaimer::new());
        let next_request_id = Arc::new(AtomicU32::new(1));
        let last_send = Arc::new(AtomicU64::new(0));
        // The connection was established (and traffic sent) right now: the
        // first keepalive deadline counts from here.
        note_send(&last_send);
        let (keepalive, quiet) = watch::channel(Some(DEFAULT_KEEPALIVE));
        let link = PingLink {
            write: Arc::clone(&write),
            sequence: Arc::clone(&sequence),
            next_request_id: Arc::clone(&next_request_id),
            last_send: Arc::clone(&last_send),
            handle_digest,
            generation: meta.generation,
            generation_nonce: Zeroizing::new(meta.generation_nonce),
            connection_nonce: Zeroizing::new(meta.connection_nonce),
            holder: Arc::clone(&meta.holder),
            state: state.clone(),
        };
        let keepalive_handle = tokio::spawn(keepalive_task(link, quiet));
        // F3: a terminal transition (server EOF, I/O error, local close) must
        // release the TCP stream even while a live `Client` still holds this
        // Arc — the request path fails closed anyway, so taking the sink is
        // safe. Aborted by `shut`/`Drop`, which then own the teardown.
        let write_releaser = {
            let write = Arc::clone(&write);
            let state = state.clone();
            tokio::spawn(async move {
                let _ = state.closed_wait().await;
                write.lock().await.take();
            })
        };
        Self {
            write,
            internal_identity: Zeroizing::new(meta.internal_identity),
            handle,
            handle_digest,
            generation: meta.generation,
            generation_nonce: Zeroizing::new(meta.generation_nonce),
            connection_nonce: Zeroizing::new(meta.connection_nonce),
            holder: meta.holder,
            sequence,
            pinned_hash: meta.pinned_hash,
            expires_at_ns: meta.expires_at_ns,
            next_request_id,
            last_send,
            state,
            reader_handle: Some(reader_handle),
            interner_cache: Arc::new(InternerCacheRegistry::new()),
            dictionary_cache,
            server_query_version: AtomicU8::new(meta.server_query_version),
            request_timeout: meta.request_timeout,
            rotation_in_progress: meta.rotation_in_progress,
            kdf_upgrade_required: meta.kdf_upgrade_required,
            server_identity_version: meta.server_identity_version,
            origin: meta.origin,
            account: meta.account,
            binding: meta.binding,
            abandoned: AbandonedTransactions::default(),
            ends_on_close: AtomicBool::new(true),
            ended: meta.ended,
            keepalive,
            keepalive_handle: Some(keepalive_handle),
            write_releaser: Some(write_releaser),
            #[cfg(test)]
            hooks,
        }
    }

    /// Quiet time before the client pings by itself, counted from the last
    /// send, so that a session which only holds subscriptions is not dropped
    /// as idle; `None` (or zero) switches it off. On by default, at
    /// [`DEFAULT_KEEPALIVE`]. Re-applying the value already in force does not
    /// restart the countdown.
    pub fn set_keepalive(&self, quiet: Option<Duration>) {
        let quiet = quiet.filter(|quiet| !quiet.is_zero());
        self.keepalive.send_if_modified(|current| {
            if *current == quiet {
                // Already in force: no notification, the countdown is kept.
                false
            } else {
                *current = quiet;
                true
            }
        });
    }

    /// Close the connection and end the session, which gives its place back:
    /// an account has 16, and a session left behind holds one until another
    /// login drops it or it expires. A client that handed its session to a
    /// [`Client::reconnect`] only closes, since the session lives on in the
    /// successor. Dropping a client closes without ending anything, as
    /// [`Client::disconnect`] does.
    pub async fn close(mut self) {
        self.state.begin_close();
        self.roll_back_before_close().await;
        if self.ends_on_close.load(Ordering::Acquire)
            && !self.state.closed_hint.load(Ordering::Acquire)
        {
            // Best effort: unanswered, the session ends by the server's rules.
            let _ = tokio::time::timeout(CLOSE_BUDGET, self.send_with_grants(&logout(false))).await;
        }
        self.shut().await;
    }

    /// Close the connection only: the session stays on the server until its
    /// own limits end it (idle and absolute lifetime, password change, key
    /// revocation, restart) and counts against the account meanwhile.
    pub async fn disconnect(mut self) {
        self.state.begin_close();
        self.roll_back_before_close().await;
        self.shut().await;
    }

    async fn roll_back_before_close(&self) {
        if !self.abandoned.is_empty() {
            // Bounded: an unanswered rollback must not keep `close` waiting.
            let _ = tokio::time::timeout(CLOSE_BUDGET, self.roll_back_abandoned()).await;
        }
    }

    async fn shut(&mut self) {
        // Terminal transition FIRST: every pending request fails with
        // `LocalClose` and every subscription handle ends BEFORE the reader
        // is torn down, so no consumer can outlive its cause.
        self.state.shutdown(CloseCause::LocalClose);
        if let Some(handle) = self.reader_handle.take() {
            handle.abort();
        }
        if let Some(handle) = self.keepalive_handle.take() {
            handle.abort();
        }
        if let Some(handle) = self.write_releaser.take() {
            handle.abort();
        }
        let mut w = self.write.lock().await;
        if let Some(w) = w.as_mut() {
            let _ = AsyncWriteExt::shutdown(w).await;
        }
        // Drop the sink with the client: no half-closed transport lingers.
        w.take();
    }

    /// The cached dictionary snapshot for `repo` in `database` (FK1-D §4):
    /// the delivered Inc plus its name↔id mirror. `None` ⇒ the client has no
    /// dictionary for this repo and must bootstrap via op 60 before lowering.
    pub fn repo_dictionary(
        &self,
        database: &str,
        repo: &str,
    ) -> Option<([u8; 16], Arc<crate::interner_cache::FieldMap>)> {
        self.dictionary_cache.repo_dictionary(database, repo)
    }

    /// The dictionaries delivered at authorization and fetched since, for a
    /// binding that lowers field names itself.
    pub fn dictionary_snapshots(
        &self,
    ) -> Vec<shamir_connect::common::wire::RepoDictionarySnapshot> {
        self.dictionary_cache.snapshots()
    }

    /// Internal accessor for the authorization-delivered dictionary cache
    /// (FK1-D §4) — used by `interner_cache::ops::Client::repo_scope`.
    pub(crate) fn dictionary_cache(&self) -> &Arc<DictionaryCache> {
        &self.dictionary_cache
    }
}

#[cfg(test)]
pub(crate) const TEST_INTERNAL_IDENTITY: [u8; 32] = [0x41; 32];
#[cfg(test)]
pub(crate) const TEST_HANDLE: [u8; 32] = [0x42; 32];
#[cfg(test)]
pub(crate) const TEST_GENERATION: u64 = 1;
#[cfg(test)]
pub(crate) const TEST_GENERATION_NONCE: [u8; 32] = [0x43; 32];
#[cfg(test)]
pub(crate) const TEST_CONNECTION_NONCE: [u8; 32] = [0x44; 32];
#[cfg(test)]
pub(crate) const TEST_HOLDER_KEY: [u8; 32] = [0x45; 32];
#[cfg(test)]
pub(crate) const TEST_PINNED_HASH: [u8; 32] = [0x47; 32];

#[cfg(test)]
pub(crate) fn test_holder_verifier() -> shamir_connect::common::credential::HolderVerifier {
    shamir_connect::common::credential::HolderVerifier::Mac(Zeroizing::new(TEST_HOLDER_KEY))
}

#[cfg(test)]
impl Client {
    /// Test-only constructor (P0 C1): build a client over injected
    /// simplex/duplex pipe halves, going through the SAME
    /// [`Self::assemble`] path (real lifecycle state + reader task).
    /// `reader` is the server→client half; `writer` the client→server half.
    pub(crate) fn for_test<R, W>(reader: R, writer: W, hooks: LifecycleHooks) -> Self
    where
        R: tokio::io::AsyncRead + Unpin + Send + 'static,
        W: tokio::io::AsyncWrite + Send + Unpin + 'static,
    {
        Self::for_test_with_timeout(reader, writer, hooks, None)
    }

    /// Like [`Self::for_test`] with an explicit per-request timeout.
    pub(crate) fn for_test_with_timeout<R, W>(
        reader: R,
        writer: W,
        hooks: LifecycleHooks,
        request_timeout: Option<std::time::Duration>,
    ) -> Self
    where
        R: tokio::io::AsyncRead + Unpin + Send + 'static,
        W: tokio::io::AsyncWrite + Send + Unpin + 'static,
    {
        Self::for_test_parts(
            reader,
            writer,
            hooks,
            request_timeout,
            TEST_PINNED_HASH,
            0,
            None,
        )
    }

    /// Shared test-construction path: assemble a client over injected pipes
    /// from explicit lifecycle hooks, request timeout, pinned server identity
    /// hash, identity version and origin.
    fn for_test_parts<R, W>(
        reader: R,
        writer: W,
        hooks: LifecycleHooks,
        request_timeout: Option<std::time::Duration>,
        pinned_hash: [u8; 32],
        server_identity_version: u64,
        origin: Option<String>,
    ) -> Self
    where
        R: tokio::io::AsyncRead + Unpin + Send + 'static,
        W: tokio::io::AsyncWrite + Send + Unpin + 'static,
    {
        let client = Self::assemble(
            reader,
            WriteSink::Test(Box::new(writer)),
            SessionMeta {
                internal_identity: TEST_INTERNAL_IDENTITY,
                handle: TEST_HANDLE,
                generation: TEST_GENERATION,
                generation_nonce: TEST_GENERATION_NONCE,
                connection_nonce: TEST_CONNECTION_NONCE,
                holder: Arc::new(HolderSigner::Mac(Zeroizing::new(TEST_HOLDER_KEY))),
                pinned_hash,
                expires_at_ns: 0,
                server_query_version: 0,
                request_timeout,
                rotation_in_progress: None,
                kdf_upgrade_required: false,
                dictionaries: Vec::new(),
                server_identity_version,
                origin,
                binding: ChannelBinding::tcp_plain(),
                account: None,
                ended: Arc::default(),
            },
            hooks,
        );
        client.ends_on_close.store(false, Ordering::Release);
        client.set_keepalive(None);
        client
    }

    /// Like [`Self::for_test_with_timeout`] with an explicit pinned server
    /// identity hash, identity version and origin.
    pub(crate) fn for_test_with_pin<R, W>(
        reader: R,
        writer: W,
        hooks: LifecycleHooks,
        pinned_hash: [u8; 32],
        server_identity_version: u64,
        origin: Option<String>,
    ) -> Self
    where
        R: tokio::io::AsyncRead + Unpin + Send + 'static,
        W: tokio::io::AsyncWrite + Send + Unpin + 'static,
    {
        Self::for_test_parts(
            reader,
            writer,
            hooks,
            None,
            pinned_hash,
            server_identity_version,
            origin,
        )
    }

    /// Assemble a client over injected pipes from a `SessionMeta` returned
    /// by `reconnect_exchange`.
    pub(crate) fn assemble_for_test<R, W>(reader: R, writer: W, meta: SessionMeta) -> Self
    where
        R: tokio::io::AsyncRead + Unpin + Send + 'static,
        W: tokio::io::AsyncWrite + Send + Unpin + 'static,
    {
        let client = Self::assemble(
            reader,
            WriteSink::Test(Box::new(writer)),
            meta,
            LifecycleHooks::default(),
        );
        client.ends_on_close.store(false, Ordering::Release);
        client.set_keepalive(None);
        client
    }

    /// Test-only: stand in for the account a primary login records.
    pub(crate) fn set_account_for_test(&mut self, account: &str) {
        self.account = Some(account.to_owned());
    }

    /// Test accessor: take the reader task's join handle so tests can await
    /// the reader's completion deterministically (no sleeps).
    pub(crate) fn take_reader_handle(&mut self) -> Option<JoinHandle<()>> {
        self.reader_handle.take()
    }

    /// Test accessor: the client's lifecycle state (`pub(in crate::client)` fields are
    /// not visible from the crate-root tests module).
    pub(crate) fn lifecycle_for_test(&self) -> &Lifecycle {
        &self.state
    }

    /// Test-only: force the negotiated server query version (e.g. to run the
    /// v2 id-keyed write/read path without a real handshake).
    pub(crate) fn set_server_query_version_for_test(&self, v: u8) {
        self.server_query_version.store(v, Ordering::SeqCst);
    }

    pub(crate) fn server_query_version_for_test(&self) -> u8 {
        self.server_query_version()
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        // Terminal transition BEFORE aborting the reader (P0 C1): Drop must
        // close subscriptions and fail pending requests with ClientDropped.
        self.state.shutdown(CloseCause::ClientDropped);
        // §B21: abort the background tasks when the Client drops without an
        // explicit `close()` call so none outlives the Client.
        for handle in [
            self.reader_handle.take(),
            self.keepalive_handle.take(),
            self.write_releaser.take(),
        ]
        .into_iter()
        .flatten()
        {
            handle.abort();
        }
    }
}
