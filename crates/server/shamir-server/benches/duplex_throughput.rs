//! Benchmark: lock-step (max_in_flight=1) vs duplex-32 (max_in_flight=32).
//!
//! Uses `request_loop` over `tokio::io::duplex` — same transport path as the
//! `duplex_loop` integration tests, but driven by the fixed-iteration
//! harness for stable timing.
//!
//! No TLS, no Argon2id, no TCP — those are transport-layer overheads that sit
//! **on top of** the in-process dispatch we want to measure here.
//!
//! ## Benchmark design
//!
//! Each iteration opens a fresh `tokio::io::duplex` pair, spawns
//! `request_loop`, sends N pre-built request frames, and drains N responses.
//! `setup` (fresh duplex pair + signed frames) is untimed; `routine` (send N,
//! drain N, teardown) is timed — hence `bench_batched_async`.
//!
//! The handler (`DelayHandler`) sleeps 1 ms per request to simulate realistic
//! IO-bound latency. With `max_in_flight=32` all N requests overlap; with
//! `max_in_flight=1` they serialise, taking N × 1 ms. The speedup is
//! therefore bounded by `min(N, 32)`.
//!
//! `ConnectionContext` is constructed once per variant (outside every timed
//! iteration) to avoid measuring redb setup overhead.

use std::hint::black_box;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use bench_scale_tool::Harness;
use tokio::io::AsyncWriteExt;

use shamir_connect::common::credential::HolderSigner;
use shamir_connect::common::envelope::ResponseEnvelope;
use shamir_connect::common::handle::SessionHandle;
use shamir_connect::common::kdf_params::KdfParams;
use shamir_connect::common::proof_envelope::{AuthenticatedRequestEnvelope, ProofRequestFrame};
use shamir_connect::common::scram::DerivedKeys;
use shamir_connect::common::time::UnixNanos;
use shamir_connect::common::transcript::SessionBindingProfile;
use shamir_connect::common::types::{BindingMode, TransportKind};
use shamir_connect::server::conn_services::ConnectionServices;
use shamir_connect::server::dispatch::{HandlerFuture, RequestHandler};
use shamir_connect::server::family::snapshot::NewFamily;
use shamir_connect::server::session::{Session, SessionPermissions, SessionStore};
use shamir_connect::server::user_record::UserRecord;
use zeroize::Zeroizing;

use shamir_server::connection::{request_loop, ConnTasks, ConnectionContext, SessionSettings};
use shamir_server::framer::{Framer, TcpFramer};

use shamir_transport_tcp::framing::{read_frame_into, write_frame_into, MAX_FRAME_SIZE_DEFAULT};

include!("bench_allocator.rs");

// ---------------------------------------------------------------------------
// Stub handler — 1 ms latency per request (simulates IO-bound work).
// ---------------------------------------------------------------------------

struct DelayHandler;

impl RequestHandler for DelayHandler {
    fn handle<'a>(
        &'a self,
        _session: &'a Session,
        req: &'a [u8],
        _conn: &'a ConnectionServices,
    ) -> HandlerFuture<'a> {
        Box::pin(async move {
            tokio::time::sleep(Duration::from_millis(1)).await;
            Ok(req.to_vec())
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

/// Shared frame signer (the strict sequence gate consumes each frame once).
type SharedGrant = Arc<Mutex<FixtureGrant>>;

/// Build a minimal `ConnectionContext` with `max_in_flight` and the shared
/// signer for its freshly-opened session family.
fn make_ctx(max_in_flight: usize) -> (Arc<ConnectionContext>, SharedGrant) {
    let kdf = KdfParams {
        memory_kb: 19_456,
        time: 2,
        parallelism: 1,
        argon2_version: 0x13,
    };
    let seed = [0x11u8; 32];
    let identity =
        shamir_connect::server::rotation::ServerIdentityState::from_material(&seed, None, None, 1);
    let secrets = Arc::new(shamir_connect::server::config::ServerSecrets {
        server_secret: [0x22u8; 32],
        lockout_secret: [0x33u8; 32],
    });
    let session_store = Arc::new(SessionStore::new());

    let temp = tempfile::TempDir::new().unwrap();
    let user_dir = Arc::new(
        shamir_server::user_directory::FjallUserDirectory::open(temp.path().join("u.redb"))
            .expect("open user dir for bench"),
    );
    let meta = Arc::new(
        shamir_server::server_meta::ServerMetaStore::open_or_init(temp.path().join("meta"))
            .expect("open server meta store for bench"),
    );
    // Leak the temp dir so the store files outlive this function.
    Box::leak(Box::new(temp));

    // Directory user + session family (SCRAM-holder family: empty credential).
    let derived =
        DerivedKeys::derive(b"bench-password", &[0x42u8; 16], &kdf).expect("derive scram keys");
    let user_id = user_dir
        .insert_with_scope(
            "bench".to_string(),
            UserRecord {
                salt: [0x42u8; 16],
                stored_key: derived.stored_key,
                server_key: derived.server_key,
                kdf_params: kdf,
                tickets_invalid_before_ns: 0,
            },
            None,
        )
        .expect("insert bench user");
    let holder = HolderSigner::Mac(Zeroizing::new([0x5cu8; 32]));
    let family_store = Arc::new(shamir_connect::server::family::store::SessionFamilyStore::new());
    let now = UnixNanos::try_now().expect("bench clock").as_u64();
    let opened = family_store
        .open_family(
            NewFamily {
                user_id,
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
        .expect("open bench session family");
    let snapshot = family_store
        .snapshot_for_handle(&opened.handle)
        .expect("bench family snapshot");
    let sid = *snapshot.internal_identity.as_bytes();
    session_store.insert(
        sid,
        Session::new(
            user_id,
            "bench".into(),
            SessionPermissions::from_roles(vec!["read_write".into()]),
            TransportKind::Tcp,
            BindingMode::TlsExporter,
            [0u8; 32],
            now,
        ),
    );

    let chain = shamir_connect::server::audit_chain::AuditChain::new([0u8; 32]);
    struct NoopAppender;
    impl shamir_connect::server::audit_chain::AuditAppender for NoopAppender {
        fn append_entry(
            &self,
            _entry: &shamir_connect::server::audit_chain::AuditEntry,
        ) -> Result<(), std::io::Error> {
            Ok(())
        }
        fn checkpoint(&self, _next_seq: u64, _prev_hmac: &[u8; 32]) -> Result<(), std::io::Error> {
            Ok(())
        }
    }
    let appender =
        Arc::new(NoopAppender) as Arc<dyn shamir_connect::server::audit_chain::AuditAppender>;
    let audit = Arc::new(shamir_connect::server::audit_chain::AuditChainWriter::new(
        chain, appender,
    ));

    let ctx = ConnectionContext::new(
        Arc::new(identity),
        secrets,
        kdf,
        session_store,
        user_dir,
        Arc::new(shamir_connect::server::lockout::InMemoryLockoutStore::new()),
        Arc::new(shamir_connect::server::rate_limit::InMemoryRateLimiter::new(0)),
        Arc::new(shamir_connect::server::argon2_semaphore::Argon2Semaphore::with_capacity(4)),
        audit,
        SessionSettings {
            family_store,
            audience: "shamir-db".to_owned(),
            canonical_authorities: vec!["127.0.0.1:0".to_owned()],
            origin: None,
            listener_profile: "tcp".to_owned(),
        },
        Arc::new(DelayHandler),
        BindingMode::TlsExporter,
        TransportKind::Tcp,
        None,
        Duration::from_secs(5),
        shamir_tunables::instance_defaults::CONN_IDLE_TIMEOUT,
        max_in_flight,
        meta,
        None,
        0,
        ConnTasks::new(tokio_util::sync::CancellationToken::new()),
    );

    let grant = Arc::new(Mutex::new(FixtureGrant {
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
    }));

    (ctx, grant)
}

/// Pre-build length-framed request bytes for rid 1..=n (untimed setup).
async fn build_frames(n: u32, grant: SharedGrant) -> Vec<Vec<u8>> {
    let frames: Vec<Vec<u8>> = {
        let mut grant = grant.lock().expect("bench grant lock");
        (1..=n).map(|rid| grant.frame(rid, b"ping")).collect()
    };
    let mut out = Vec::with_capacity(n as usize);
    for frame in frames {
        let mut framed = Vec::with_capacity(64);
        let mut scratch = Vec::with_capacity(64);
        write_frame_into(&mut framed, &frame, &mut scratch)
            .await
            .unwrap();
        out.push(framed);
    }
    out
}

/// Timed region: open a duplex pair, spawn `request_loop`, send N frames,
/// drain N responses, then tear down.
async fn run_round(ctx: Arc<ConnectionContext>, grant: SharedGrant, frames: Vec<Vec<u8>>) {
    let n = frames.len();

    // Generous buffer: 4 MiB prevents send-side blocking.
    let (server_io, client_io) = tokio::io::duplex(4 * 1024 * 1024);
    let (server_r, server_w) = TcpFramer::new(server_io).split();

    let session = grant.lock().expect("bench grant lock").session.clone();
    let loop_task = tokio::spawn(request_loop(ctx, server_r, server_w, session));

    let (mut cr, mut cw) = tokio::io::split(client_io);

    // Sender: fire all N frames without waiting for responses.
    let send_task = tokio::spawn(async move {
        for frame in frames {
            cw.write_all(&frame).await.unwrap();
        }
        cw
    });

    // Receiver: drain exactly N responses.
    let mut buf = Vec::new();
    for _ in 0..n {
        buf.clear();
        read_frame_into(&mut cr, MAX_FRAME_SIZE_DEFAULT, &mut buf)
            .await
            .unwrap();
        let resp = ResponseEnvelope::from_msgpack(&buf).unwrap();
        black_box(resp);
    }

    // Teardown: drop both client halves to signal EOF to the server.
    let cw = send_task.await.unwrap();
    drop(cw);
    drop(cr);
    let _ = loop_task.await;
}

// ---------------------------------------------------------------------------
// Benchmark registration
// ---------------------------------------------------------------------------

fn main() {
    let mut h = Harness::new("duplex_throughput", env!("CARGO_MANIFEST_DIR"));

    // N = in-flight request count is a genuine structural axis (pipelining:
    // does max_in_flight=32 beat lock-step max_in_flight=1?). Default =
    // smallest tier only (n=4 — cheap even under the 1 ms-per-request
    // DelayHandler in lock-step mode); set BENCH_DUPLEX_THROUGHPUT_SCALING=1
    // to run the full ladder.
    let wide = std::env::var("BENCH_DUPLEX_THROUGHPUT_SCALING")
        .map(|v| matches!(v.as_str(), "1" | "true" | "yes" | "on"))
        .unwrap_or(false);
    let ns: &[u32] = if wide { &[10u32, 32u32] } else { &[4u32] };
    for &n in ns {
        // --- lock-step: max_in_flight = 1 ---
        {
            let (ctx_lockstep, grant_lockstep) = make_ctx(1);
            h.bench_batched_async(
                &format!("duplex_throughput/lockstep_cap1/n_{n}"),
                {
                    let grant = grant_lockstep.clone();
                    move || build_frames(n, grant.clone())
                },
                {
                    let ctx = ctx_lockstep.clone();
                    let grant = grant_lockstep.clone();
                    move |frames| {
                        let ctx = ctx.clone();
                        let grant = grant.clone();
                        async move {
                            run_round(ctx, grant, frames).await;
                        }
                    }
                },
            );
        }

        // --- duplex: max_in_flight = 32 ---
        {
            let (ctx_duplex, grant_duplex) = make_ctx(32);
            h.bench_batched_async(
                &format!("duplex_throughput/duplex_cap32/n_{n}"),
                {
                    let grant = grant_duplex.clone();
                    move || build_frames(n, grant.clone())
                },
                {
                    let ctx = ctx_duplex.clone();
                    let grant = grant_duplex.clone();
                    move |frames| {
                        let ctx = ctx.clone();
                        let grant = grant.clone();
                        async move {
                            run_round(ctx, grant, frames).await;
                        }
                    }
                },
            );
        }
    }

    h.run();
}
