//! Integration tests for the duplex request loop (M1).
//!
//! Drives `request_loop` directly via `TcpFramer` over `tokio::io::duplex`,
//! using a stub `RequestHandler` that can simulate slow and fast responses.
//!
//! # Test layout
//!
//! * **Test 1** — overtake: a slow request (rid=1) is sent first, then a fast
//!   one (rid=2); with cap > 1 the fast reply arrives first.
//! * **Test 2** — lock-step (`max_in_flight = 1`): replies arrive in wire order
//!   regardless of handler speed.
//! * **Test 3** — missing session row triggers `session_expired`; the reply
//!   arrives and then the connection is closed (EOF on next read).
//! * **Test 4** — burst: 16 concurrent requests all get responses; rid set matches.
//! * **Test 7** — §B8/§B21: dispatch panic closes the connection without the
//!   idle timeout (current-thread runtime; cap=1 permit wait and cap=2
//!   pending-read variants).
//! * **Test 8** — partial frame: only the first 2 bytes of a second framed
//!   request arrive while rid=1 is gated in the handler (cap=2, 1-byte
//!   duplex buffer); after release and the first reply, the remainder is
//!   consumed and the second reply arrives.

use shamir_collections::TFxSet;
use std::sync::Arc;
use std::time::Duration;

use tokio::io::duplex;
use tokio::io::AsyncWriteExt;
use tokio::sync::Notify;
use tokio::time::timeout;

use shamir_connect::common::credential::HolderSigner;
use shamir_connect::common::envelope::{ErrorEnvelope, ResponseEnvelope};
use shamir_connect::common::handle::SessionHandle;
use shamir_connect::common::kdf_params::KdfParams;
use shamir_connect::common::proof_envelope::{AuthenticatedRequestEnvelope, ProofRequestFrame};
use shamir_connect::common::scram::DerivedKeys;
use shamir_connect::common::time::UnixNanos;
use shamir_connect::common::transcript::SessionBindingProfile;
use shamir_connect::common::types::{BindingMode, TransportKind};
use shamir_connect::server::argon2_semaphore::Argon2Semaphore;
use shamir_connect::server::audit_chain::{
    AuditAppender, AuditChain, AuditChainWriter, AuditEntry,
};
use shamir_connect::server::conn_services::ConnectionServices;
use shamir_connect::server::dispatch::{HandlerFuture, RequestHandler};
use shamir_connect::server::family::snapshot::NewFamily;
use shamir_connect::server::family::store::SessionFamilyStore;
use shamir_connect::server::lockout::InMemoryLockoutStore;
use shamir_connect::server::rate_limit::InMemoryRateLimiter;
use shamir_connect::server::rotation::ServerIdentityState;
use shamir_connect::server::session::{Session, SessionPermissions, SessionStore};
use shamir_connect::server::user_record::UserRecord;
use zeroize::Zeroizing;

use shamir_server::connection::{request_loop, ConnTasks, SessionSettings};
use shamir_server::framer::{Framer, TcpFramer};

use shamir_transport_tcp::framing::{read_frame_into, write_frame_into, MAX_FRAME_SIZE_DEFAULT};

// ---------------------------------------------------------------------------
// Stub handler
// ---------------------------------------------------------------------------

/// A minimal `RequestHandler` for testing.
///
/// * When `gate` is `Some`, every request waits for one `Notify` permit
///   before echoing (per-fixture gate — no global state; test 8).
/// * Everything else → echo unchanged.
struct StubHandler {
    gate: Option<Arc<Notify>>,
    slow_gate: Option<Arc<Notify>>,
}

impl StubHandler {
    /// Ungated handler: every request echoes immediately.
    fn ungated() -> Self {
        Self {
            gate: None,
            slow_gate: None,
        }
    }
}

impl RequestHandler for StubHandler {
    fn handle<'a>(
        &'a self,
        _session: &'a Session,
        req: &'a [u8],
        _conn: &'a ConnectionServices,
    ) -> HandlerFuture<'a> {
        Box::pin(async move {
            if let Some(gate) = &self.gate {
                // `notify_one` stores a permit when no waiter is parked, so
                // releasing before the handler awaits is still deterministic.
                gate.notified().await;
            }
            match req {
                b"slow" => {
                    if let Some(gate) = &self.slow_gate {
                        gate.notified().await;
                    } else {
                        tokio::time::sleep(Duration::from_millis(200)).await;
                    }
                    Ok(b"slow_ok".to_vec())
                }
                b"fast" => Ok(b"fast_ok".to_vec()),
                // §B8/B21 test trigger: the panic must become a JoinError in
                // the request loop's JoinSet, never a reply.
                b"panic" => panic!("controlled dispatch panic (duplex test 7)"),
                other => Ok(other.to_vec()),
            }
        })
    }
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// A signed request-frame source bound to one open session family.
struct FixtureGrant {
    session: Arc<shamir_server::connection::ConnectionSession>,
    handle: SessionHandle,
    generation: u64,
    generation_nonce: [u8; 32],
    connection_nonce: [u8; 32],
    holder: HolderSigner,
    next_sequence: u64,
}

impl FixtureGrant {
    /// Sign and encode one request frame with the next sequence number.
    fn frame(&mut self, request_id: u32, body: &[u8]) -> Vec<u8> {
        let envelope = AuthenticatedRequestEnvelope {
            handle_digest: self.handle.digest(),
            generation: self.generation,
            connection_nonce: self.connection_nonce,
            generation_nonce: self.generation_nonce,
            sequence: self.next_sequence,
            request_id: Some(request_id),
            body: body.to_vec(),
        };
        self.next_sequence += 1;
        ProofRequestFrame::sign(envelope, &self.holder)
            .expect("sign request frame")
            .to_msgpack()
            .expect("encode request frame")
    }
}

/// Build a minimal `Arc<ConnectionContext>` with the given `max_in_flight` and
/// a freshly-opened session family (with the matching `Session` row inserted
/// when `insert_session`). Uses the production `CONN_IDLE_TIMEOUT` default;
/// use [`make_ctx_with_session_and_idle_timeout`] to override it.
fn make_ctx_with_session(
    max_in_flight: usize,
) -> (
    Arc<shamir_server::connection::ConnectionContext>,
    FixtureGrant,
) {
    make_ctx_with_session_and_idle_timeout(
        max_in_flight,
        shamir_tunables::instance_defaults::CONN_IDLE_TIMEOUT,
        true,
        StubHandler::ungated(),
    )
}

/// Same as [`make_ctx_with_session`] but installs a caller-built
/// [`StubHandler`] (e.g. a gated one for test 8).
fn make_ctx_with_session_handler(
    max_in_flight: usize,
    handler: StubHandler,
) -> (
    Arc<shamir_server::connection::ConnectionContext>,
    FixtureGrant,
) {
    make_ctx_with_session_and_idle_timeout(
        max_in_flight,
        shamir_tunables::instance_defaults::CONN_IDLE_TIMEOUT,
        true,
        handler,
    )
}

/// Same as [`make_ctx_with_session`] but with an explicit `idle_timeout`, so
/// tests can exercise the post-auth idle-timeout close path (task #616 pt.3)
/// without waiting on the 600 s production default. When `insert_session` is
/// false the `SessionStore` row is left out, so every dispatch yields
/// `session_expired`.
fn make_ctx_with_session_and_idle_timeout(
    max_in_flight: usize,
    idle_timeout: Duration,
    insert_session: bool,
    handler: StubHandler,
) -> (
    Arc<shamir_server::connection::ConnectionContext>,
    FixtureGrant,
) {
    let kdf = KdfParams {
        memory_kb: 19_456,
        time: 2,
        parallelism: 1,
        argon2_version: 0x13,
    };

    let seed = [0x11u8; 32];
    let identity = ServerIdentityState::from_material(&seed, None, None, 1);

    let secrets = Arc::new(shamir_connect::server::config::ServerSecrets {
        server_secret: [0x22u8; 32],
        lockout_secret: [0x33u8; 32],
    });

    let session_store = Arc::new(SessionStore::new());

    // User directory in a temp file (TempDir kept alive via Box::leak for test).
    let temp = tempfile::TempDir::new().unwrap();
    let user_dir = Arc::new(
        shamir_server::user_directory::FjallUserDirectory::open(temp.path().join("u.redb"))
            .expect("open user dir for test"),
    );
    let meta = Arc::new(
        shamir_server::server_meta::ServerMetaStore::open_or_init(temp.path().join("meta"))
            .expect("open server meta store for test"),
    );
    // Leak the temp dir so the store files live until process exit (test only).
    Box::leak(Box::new(temp));

    // Insert a directory user so family admission can recheck it.
    let derived =
        DerivedKeys::derive(b"duplex-test-password", &[0x42u8; 16], &kdf).expect("derive scram");
    let user_id = user_dir
        .insert_with_scope(
            "test".to_string(),
            UserRecord {
                salt: [0x42u8; 16],
                stored_key: derived.stored_key,
                server_key: derived.server_key,
                kdf_params: kdf,
                tickets_invalid_before_ns: 0,
            },
            None,
        )
        .expect("insert fixture user");

    // Open one session family; holder is a symmetric key the tests sign with.
    let holder = HolderSigner::Mac(Zeroizing::new([0x5cu8; 32]));
    let family_store = Arc::new(SessionFamilyStore::new());
    let now = UnixNanos::try_now().expect("fixture clock").as_u64();
    let opened = family_store
        .open_family(
            NewFamily {
                user_id,
                // Empty credential id = SCRAM (password) family.
                credential_id: String::new(),
                credential_epoch: 0,
                audience: "shamir-db".to_owned(),
                origin: None,
                binding: SessionBindingProfile::new(
                    "tcp".to_owned(),
                    TransportKind::Tcp,
                    BindingMode::TlsExporter,
                    [0u8; 32],
                ),
                holder: holder.verifying(),
            },
            now,
        )
        .expect("open fixture session family");
    let snapshot = family_store
        .snapshot_for_handle(&opened.handle)
        .expect("fixture family snapshot");
    let sid = *snapshot.internal_identity.as_bytes();

    if insert_session {
        session_store.insert(
            sid,
            Session::new(
                user_id,
                "test".into(),
                SessionPermissions::from_roles(vec!["read_write".into()]),
                TransportKind::Tcp,
                BindingMode::TlsExporter,
                [0u8; 32],
                now,
            ),
        );
    }

    // No-op audit: in-memory chain + noop appender.
    let chain = AuditChain::new([0u8; 32]);
    struct NoopAppender;
    impl AuditAppender for NoopAppender {
        fn append_entry(&self, _entry: &AuditEntry) -> Result<(), std::io::Error> {
            Ok(())
        }
        fn checkpoint(&self, _next_seq: u64, _prev_hmac: &[u8; 32]) -> Result<(), std::io::Error> {
            Ok(())
        }
    }
    let appender = Arc::new(NoopAppender) as Arc<dyn AuditAppender>;
    let audit = Arc::new(AuditChainWriter::new(chain, appender));

    let ctx = shamir_server::connection::ConnectionContext::new(
        Arc::new(identity),
        secrets,
        kdf,
        session_store,
        user_dir,
        Arc::new(InMemoryLockoutStore::new()),
        Arc::new(InMemoryRateLimiter::new(0)),
        Arc::new(Argon2Semaphore::with_capacity(4)),
        audit,
        SessionSettings {
            family_store,
            audience: "shamir-db".to_owned(),
            canonical_authorities: vec!["127.0.0.1:0".to_owned()],
            origin: None,
            listener_profile: "tcp".to_owned(),
        },
        Arc::new(handler),
        BindingMode::TlsExporter,
        TransportKind::Tcp,
        None,
        Duration::from_secs(5),
        idle_timeout,
        max_in_flight,
        meta,
        None,
        0,
        ConnTasks::new(tokio_util::sync::CancellationToken::new()),
    );

    let grant = FixtureGrant {
        session: Arc::new(shamir_server::connection::ConnectionSession::new(
            opened.handle,
            *snapshot.connection_nonce.as_bytes(),
        )),
        handle: opened.handle,
        generation: snapshot.generation.as_u64(),
        generation_nonce: *snapshot.generation_nonce.as_bytes(),
        connection_nonce: *snapshot.connection_nonce.as_bytes(),
        holder,
        next_sequence: 0,
    };

    (ctx, grant)
}

/// Write one signed request frame onto `writer`.
async fn client_send<W: tokio::io::AsyncWrite + Unpin>(
    writer: &mut W,
    grant: &mut FixtureGrant,
    rid: u32,
    body: &[u8],
) {
    let bytes = grant.frame(rid, body);
    let mut scratch = Vec::new();
    write_frame_into(writer, &bytes, &mut scratch)
        .await
        .unwrap();
}

/// Read one `ResponseEnvelope` and return its `request_id`.
async fn client_recv_rid<R: tokio::io::AsyncRead + Unpin>(reader: &mut R) -> u32 {
    let mut buf = Vec::new();
    read_frame_into(reader, MAX_FRAME_SIZE_DEFAULT, &mut buf)
        .await
        .unwrap();
    let resp = ResponseEnvelope::from_msgpack(&buf).unwrap();
    resp.request_id.expect("response must carry a request_id")
}

/// Read one `ErrorEnvelope` and return the error string.
async fn client_recv_error<R: tokio::io::AsyncRead + Unpin>(reader: &mut R) -> String {
    let mut buf = Vec::new();
    read_frame_into(reader, MAX_FRAME_SIZE_DEFAULT, &mut buf)
        .await
        .unwrap();
    // May be ResponseEnvelope or ErrorEnvelope; try error first.
    if let Ok(err) = ErrorEnvelope::from_msgpack(&buf) {
        return err.error;
    }
    panic!("expected ErrorEnvelope but got something else");
}

// ---------------------------------------------------------------------------
// Test 1 — overtake: fast response arrives before slow with cap > 1
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn duplex_test1_fast_overtakes_slow() {
    let slow_release = Arc::new(Notify::new());
    let (ctx, mut grant) = make_ctx_with_session_handler(
        8,
        StubHandler {
            gate: None,
            slow_gate: Some(Arc::clone(&slow_release)),
        },
    );

    let (server_io, client_io) = duplex(128 * 1024);
    let (server_r, server_w) = TcpFramer::new(server_io).split();

    let loop_task = tokio::spawn(request_loop(ctx, server_r, server_w, grant.session.clone()));

    let (mut cr, mut cw) = tokio::io::split(client_io);

    // Send slow (rid=1) then fast (rid=2) without waiting.
    client_send(&mut cw, &mut grant, 1, b"slow").await;
    client_send(&mut cw, &mut grant, 2, b"fast").await;

    let first = timeout(Duration::from_secs(30), client_recv_rid(&mut cr))
        .await
        .expect("first reply timed out");
    assert_eq!(first, 2, "fast request (rid=2) should arrive first");
    slow_release.notify_one();
    let second = timeout(Duration::from_secs(30), client_recv_rid(&mut cr))
        .await
        .expect("second reply timed out");
    assert_eq!(second, 1, "slow request (rid=1) should arrive second");

    // Drop both halves so the underlying DuplexStream is closed; this
    // signals EOF to the server's reader and allows request_loop to exit.
    drop(cw);
    drop(cr);
    let _ = loop_task.await;
}

// ---------------------------------------------------------------------------
// Test 2 — lock-step: max_in_flight=1 forces ordered replies
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn duplex_test2_cap1_lockstep_order() {
    let (ctx, mut grant) = make_ctx_with_session(1);

    let (server_io, client_io) = duplex(128 * 1024);
    let (server_r, server_w) = TcpFramer::new(server_io).split();

    let loop_task = tokio::spawn(request_loop(ctx, server_r, server_w, grant.session.clone()));

    let (mut cr, mut cw) = tokio::io::split(client_io);

    // Send slow (rid=1) then fast (rid=2).
    // With cap=1 the reader stalls after accepting rid=1 until its permit
    // is released — so rid=2 is dispatched only after rid=1 completes.
    client_send(&mut cw, &mut grant, 1, b"slow").await;
    client_send(&mut cw, &mut grant, 2, b"fast").await;

    let first = timeout(Duration::from_secs(30), client_recv_rid(&mut cr))
        .await
        .expect("first reply timed out");
    let second = timeout(Duration::from_secs(30), client_recv_rid(&mut cr))
        .await
        .expect("second reply timed out");

    assert_eq!(first, 1, "cap=1: first reply must be rid=1 (slow)");
    assert_eq!(second, 2, "cap=1: second reply must be rid=2 (fast)");

    drop(cw);
    drop(cr);
    let _ = loop_task.await;
}

// ---------------------------------------------------------------------------
// Test 3 — ReplyAndBreak: missing session row → reply + connection close
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn duplex_test3_reply_and_close_on_session_expired() {
    // Open a family WITHOUT inserting the Session row: dispatch cannot find
    // the session and must answer session_expired.
    let (ctx, mut grant) = make_ctx_with_session_and_idle_timeout(
        8,
        shamir_tunables::instance_defaults::CONN_IDLE_TIMEOUT,
        false,
        StubHandler::ungated(),
    );

    let (server_io, client_io) = duplex(128 * 1024);
    let (server_r, server_w) = TcpFramer::new(server_io).split();

    // The frame is valid (proof, family, generation all match), but the
    // session row is absent — the loop replies session_expired before closing.
    let loop_task = tokio::spawn(request_loop(ctx, server_r, server_w, grant.session.clone()));

    let (mut cr, mut cw) = tokio::io::split(client_io);

    client_send(&mut cw, &mut grant, 42, b"anything").await;

    let err = timeout(Duration::from_secs(30), client_recv_error(&mut cr))
        .await
        .expect("error reply timed out");
    assert_eq!(err, "session_expired");

    // Server must close the connection; next read returns an error.
    let mut buf = Vec::new();
    let result = timeout(
        Duration::from_secs(30),
        read_frame_into(&mut cr, MAX_FRAME_SIZE_DEFAULT, &mut buf),
    )
    .await
    .expect("close signal timed out");
    assert!(
        result.is_err(),
        "connection must be closed after session_expired response"
    );

    // Drop both halves so the underlying DuplexStream closes; this allows
    // the server's blocking read_frame_into to see EOF and exit.
    drop(cr);
    drop(cw);
    let _ = loop_task.await;
}

// ---------------------------------------------------------------------------
// Test 5 — Defect B regression: server exits even when client holds the
// TCP half open after receiving session_expired (ReplyAndClose path).
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn duplex_test5_server_exits_after_reply_and_close_without_client_eof() {
    // Context with NO inserted session — every request will yield session_expired.
    let (ctx, mut grant) = make_ctx_with_session_and_idle_timeout(
        8,
        shamir_tunables::instance_defaults::CONN_IDLE_TIMEOUT,
        false,
        StubHandler::ungated(),
    );

    let (server_io, client_io) = duplex(128 * 1024);
    let (server_r, server_w) = TcpFramer::new(server_io).split();

    let loop_task = tokio::spawn(request_loop(ctx, server_r, server_w, grant.session.clone()));

    let (mut cr, mut cw) = tokio::io::split(client_io);

    // Send one request.
    client_send(&mut cw, &mut grant, 1, b"anything").await;

    // Read the session_expired error reply.
    let err = timeout(Duration::from_secs(30), client_recv_error(&mut cr))
        .await
        .expect("error reply timed out");
    assert_eq!(err, "session_expired");

    // Intentionally do NOT close `cw` or `cr` — the client holds the
    // connection open. The server must still terminate on its own because the
    // writer task exited after ReplyAndClose, and the reader's select! branch
    // catches that (Defect B fix).
    // §B21: assert BOTH result levels — the task must have been joined (`Ok`)
    // and `request_loop` itself must have returned normally (`Ok(())`), not
    // unwound; `is_ok()` on the outer join alone would also accept a panic.
    let server_result = timeout(Duration::from_secs(2), loop_task).await;
    assert!(
        matches!(server_result, Ok(Ok(()))),
        "request_loop must exit normally within 2 s after ReplyAndClose even if \
         client holds the socket open; got {server_result:?}"
    );

    // Cleanup — drop client halves now that the test assertion passed.
    drop(cw);
    drop(cr);
}

// ---------------------------------------------------------------------------
// Test 4 — burst: 16 concurrent requests all get responses
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn duplex_test4_burst_16_requests() {
    const N: u32 = 16;
    let (ctx, mut grant) = make_ctx_with_session(N as usize);

    let (server_io, client_io) = duplex(512 * 1024);
    let (server_r, server_w) = TcpFramer::new(server_io).split();

    let loop_task = tokio::spawn(request_loop(ctx, server_r, server_w, grant.session.clone()));

    let (mut cr, mut cw) = tokio::io::split(client_io);

    // Send all 16 requests without waiting.
    for rid in 1..=N {
        client_send(&mut cw, &mut grant, rid, b"fast").await;
    }

    // Collect all 16 responses.
    let mut received_rids = TFxSet::default();
    for _ in 0..N {
        let rid = timeout(Duration::from_secs(30), client_recv_rid(&mut cr))
            .await
            .expect("burst reply timed out");
        received_rids.insert(rid);
    }

    let expected: TFxSet<u32> = (1..=N).collect();
    assert_eq!(
        received_rids, expected,
        "all 16 rids must be received exactly once"
    );

    drop(cw);
    drop(cr);
    let _ = loop_task.await;
}

// ---------------------------------------------------------------------------
// Test 6 — post-auth idle timeout: an authenticated connection that never
// sends a frame is closed by the server once `idle_timeout` elapses
// (task #616 pt.3). Symmetric to the existing `auth_init_timeout` coverage,
// but for the *post*-auth phase.
// ---------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn duplex_test6_idle_timeout_closes_silent_connection() {
    let idle_timeout = Duration::from_millis(200);
    let (ctx, grant) =
        make_ctx_with_session_and_idle_timeout(8, idle_timeout, true, StubHandler::ungated());

    let (server_io, client_io) = duplex(128 * 1024);
    let (server_r, server_w) = TcpFramer::new(server_io).split();

    let loop_task = tokio::spawn(request_loop(ctx, server_r, server_w, grant.session));

    let (mut cr, cw) = tokio::io::split(client_io);

    // Deliberately send nothing. The server must close the connection on its
    // own once `idle_timeout` elapses, without the client ever writing or
    // closing its half.
    let mut buf = Vec::new();
    let result = timeout(
        Duration::from_secs(2),
        read_frame_into(&mut cr, MAX_FRAME_SIZE_DEFAULT, &mut buf),
    )
    .await
    .expect("server did not close the idle connection within 2s");
    assert!(
        result.is_err(),
        "server must close the connection after idle_timeout elapses with no frames"
    );

    drop(cw);
    drop(cr);
    // §B21: the idle-timeout close path must also join cleanly — a panic of
    // the inner loop would surface here as `Err(JoinError)`.
    let server_result = loop_task.await;
    assert!(
        matches!(server_result, Ok(())),
        "request_loop must finish normally after the idle close; got {server_result:?}"
    );
}

// ---------------------------------------------------------------------------
// Test 7 — §B8/§B21: a dispatch panic closes the affected connection without
// waiting for the idle timeout. The client sends one request whose handler
// panics, then holds the connection open and sends nothing more (no second
// frame, no EOF). Only the JoinError wake-up added to the permit and read
// selects can end the loop in time.
//
// Both variants run on the CURRENT-THREAD runtime: the spawned request_loop
// cannot execute until the parent parks, so dispatch (and the panic) can
// never race ahead of the loop reaching its permit / read wait — the wake-up
// is exercised deterministically, not by scheduler luck.
// ---------------------------------------------------------------------------

#[tokio::test(start_paused = true)]
async fn duplex_test7_dispatch_panic_closes_connection_without_idle_wait() {
    // Production default idle timeout (600 s): if the loop only woke on the
    // idle timer, the 2 s join below would time out. max_in_flight = 1 so
    // the loop is parked on the PERMIT when the handler panics.
    let (ctx, mut grant) = make_ctx_with_session(1);

    let (server_io, client_io) = duplex(128 * 1024);
    let (server_r, server_w) = TcpFramer::new(server_io).split();

    let loop_task = tokio::spawn(request_loop(ctx, server_r, server_w, grant.session.clone()));

    let (mut cr, mut cw) = tokio::io::split(client_io);

    client_send(&mut cw, &mut grant, 7, b"panic").await;

    // No reply is produced by a panicked handler; the loop must still exit
    // well before the idle timeout. The panic belongs to the dispatch task,
    // so the outer task must join with `Ok(())`.
    let server_result = timeout(Duration::from_secs(2), loop_task)
        .await
        .expect("dispatch panic must close the connection long before the idle timeout");
    assert!(
        matches!(server_result, Ok(())),
        "request_loop must return normally after a dispatch panic; got {server_result:?}"
    );

    // The writer half is shut down, so the silent client sees the close.
    let mut buf = Vec::new();
    let result = timeout(
        Duration::from_secs(2),
        read_frame_into(&mut cr, MAX_FRAME_SIZE_DEFAULT, &mut buf),
    )
    .await
    .expect("close signal timed out after dispatch panic");
    assert!(
        result.is_err(),
        "connection must be closed after a dispatch panic"
    );

    drop(cw);
    drop(cr);
}

/// Same as test 7, but with `max_in_flight = 2`: the single in-flight
/// request leaves the loop parked on its PENDING READ (not the permit), so
/// the dispatch panic must wake the read select to close the connection.
#[tokio::test(start_paused = true)]
async fn duplex_test7b_dispatch_panic_wakes_pending_read_cap2() {
    let (ctx, mut grant) = make_ctx_with_session(2);

    let (server_io, client_io) = duplex(128 * 1024);
    let (server_r, server_w) = TcpFramer::new(server_io).split();

    let loop_task = tokio::spawn(request_loop(ctx, server_r, server_w, grant.session.clone()));

    let (mut cr, mut cw) = tokio::io::split(client_io);

    // One request = one in-flight slot (< cap=2), so the loop is waiting on
    // the next frame when the handler panics.
    client_send(&mut cw, &mut grant, 7, b"panic").await;

    let server_result = timeout(Duration::from_secs(2), loop_task)
        .await
        .expect("dispatch panic must close the connection long before the idle timeout");
    assert!(
        matches!(server_result, Ok(())),
        "request_loop must return normally after a dispatch panic; got {server_result:?}"
    );

    let mut buf = Vec::new();
    let result = timeout(
        Duration::from_secs(2),
        read_frame_into(&mut cr, MAX_FRAME_SIZE_DEFAULT, &mut buf),
    )
    .await
    .expect("close signal timed out after dispatch panic");
    assert!(
        result.is_err(),
        "connection must be closed after a dispatch panic"
    );

    drop(cw);
    drop(cr);
}

// ---------------------------------------------------------------------------
// Test 8 — partial frame: rid=1 is dispatched (one in-flight slot of cap=2)
// and parks inside the gated handler, so the loop proceeds to its NEXT
// admission read — a pending read that consumes bytes without being able to
// dispatch frame 2 yet. The client writes just the FIRST 2 BYTES of the
// next framed request (`[u32 BE len][msgpack]`, so those bytes are the high
// half of the length header); the 1-byte duplex buffer forces the pending
// reader to consume at least one of them. (cap=1 would deadlock: the permit
// is acquired BEFORE the read, so the reader stays parked and nobody
// consumes the buffered byte.) After the handler is released and the first
// reply arrives, the remainder completes frame 2 and its reply comes back.
// ---------------------------------------------------------------------------

#[tokio::test(start_paused = true)]
async fn duplex_test8_partial_frame_consumed_while_gated() {
    let gate = Arc::new(Notify::new());
    let (ctx, mut grant) = make_ctx_with_session_handler(
        2,
        StubHandler {
            gate: Some(gate.clone()),
            slow_gate: None,
        },
    );

    // Capacity 1: the client can only buffer a single byte before the server
    // reader must consume it.
    let (server_io, client_io) = duplex(1);
    let (server_r, server_w) = TcpFramer::new(server_io).split();

    let loop_task = tokio::spawn(request_loop(ctx, server_r, server_w, grant.session.clone()));

    let (mut cr, mut cw) = tokio::io::split(client_io);

    // Request 1 dispatches and parks inside the gated handler, holding one
    // of the two in-flight slots; the loop's next read is admitted and
    // pending (cap=2).
    client_send(&mut cw, &mut grant, 1, b"gated").await;

    // Build frame 2 ([u32 BE len][payload], per shamir_transport_tcp framing)
    // and write ONLY its first 2 bytes while rid=1 is gated. write_all of two
    // bytes into a 1-byte-buffer duplex can only complete because the
    // admitted pending read consumes them (dispatch of frame 2 itself is
    // still gated by the in-flight bookkeeping, not by the reader).
    let payload = grant.frame(2, b"tail");
    let mut framed = Vec::with_capacity(4 + payload.len());
    framed.extend_from_slice(&(payload.len() as u32).to_be_bytes());
    framed.extend_from_slice(&payload);
    cw.write_all(&framed[..2])
        .await
        .expect("partial frame-2 header must be consumed by the pending reader");
    cw.flush().await.expect("flush partial header");

    // Release the gated handler. `notify_one` stores a permit if the handler
    // has not parked on `notified()` yet, so this is race-free.
    gate.notify_one();

    // First reply: permit released, rid=1 answered in wire order.
    let first = timeout(Duration::from_secs(2), client_recv_rid(&mut cr))
        .await
        .expect("first (gated) reply timed out");
    assert_eq!(first, 1);

    // Now complete frame 2 and release its handler; the pending partial read
    // must be resumed, not discarded.
    cw.write_all(&framed[2..])
        .await
        .expect("frame-2 remainder must be accepted");
    cw.flush().await.expect("flush frame-2 remainder");
    gate.notify_one();

    let second = timeout(Duration::from_secs(2), client_recv_rid(&mut cr))
        .await
        .expect("second reply timed out");
    assert_eq!(second, 2, "partial frame must complete and dispatch rid=2");

    drop(cw);
    drop(cr);
    loop_task.await.expect("request_loop task must not panic");
}
