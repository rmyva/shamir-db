//! Wire-path latency benches — Д2 (interactive tx lifecycle) and
//! Д3 (SCRAM handshake + reconnect fast-path).
//!
//! ## What this measures
//!
//! Group 1 — `interactive_tx_lifecycle` — drives the full
//! `tx_begin` → `tx_execute` → `tx_commit` round-trip through
//! `ShamirDbHandler::handle()` with msgpack-encoded `DbRequest`s.
//! No socket, no TLS, no Argon2 — same in-process harness as
//! `tests/interactive_tx_e2e.rs`. Closes the gap left by
//! `db_handler_rps.rs`, which only benches one-shot `Execute`.
//!
//! Three workloads:
//!   * `begin_only` — open a tx and immediately roll it back.
//!     Bounded cost of `TxBegin` dispatch + registry insert.
//!   * `begin_execute_commit_minimal` — begin + one trivial insert + commit.
//!     Minimum non-trivial tx lifecycle.
//!   * `begin_execute_n_commit` — same shape but 10 inserts in the
//!     execute step. Shows how lifecycle overhead amortizes over work.
//!
//! ## Group 2 — `handshake_paths`
//!
//! Two workloads that drive a fresh in-process live server via the
//! `tests/common/`-equivalent helper mirrored to `benches/common.rs`
//! (Cargo `[[bench]]` targets cannot reach into `tests/`):
//!
//!   * `full_scram_connect` — `Client::connect()` against a freshly
//!     spawned server. Dominated by Argon2id (memory_kb=19456, t=2,
//!     p=1 — spec floor).
//!   * `reconnect_fast_path` — each iteration gets its own SCRAM session
//!     (untimed setup via `bench_batched_async`), then
//!     `Client::reconnect()` is timed: a reconnect retires the previous
//!     session handle, so a session cannot be reused across iterations.

use std::hint::black_box;
use std::rc::Rc;
use std::sync::Arc;

use bench_scale_tool::Harness;
use shamir_query_types::read::{FieldId, ScopeTable};

use shamir_connect::common::time::UnixNanos;
use shamir_connect::common::types::{BindingMode, TransportKind};
use shamir_connect::server::conn_services::ConnectionServices;
use shamir_connect::server::dispatch::RequestHandler;
use shamir_connect::server::session::{Session, SessionPermissions};

use shamir_db::access::{principal64, Actor};
use shamir_db::engine::repo::{BoxRepoFactory, RepoConfig};
use shamir_db::engine::table::TableConfig;
use shamir_db::ShamirDb;

use shamir_query_builder::batch::Batch;
use shamir_query_builder::dict::{FieldResolver, LocalFieldDictionary};
use shamir_query_builder::doc;
use shamir_query_builder::write::upsert;
use shamir_query_types::wire::codec::{wire_decode, wire_encode};

use shamir_server::db_handler::{DbRequest, DbResponse, ShamirDbHandler};

use shamir_client::{Client, ConnectOptions, ReconnectOptions};
use tempfile::TempDir;
use zeroize::Zeroizing;

#[path = "common.rs"]
mod common;

include!("bench_allocator.rs");

// ---------------------------------------------------------------------------
// Fixtures (mirror tests/interactive_tx_e2e.rs)
// ---------------------------------------------------------------------------

fn fixture_session() -> Session {
    let mut s = Session::new(
        [0xAB; 16],
        "alice".into(),
        SessionPermissions::from_roles(vec!["read_write".into()]),
        TransportKind::Tcp,
        BindingMode::TlsExporter,
        [0u8; 32],
        UnixNanos::now().as_u64(),
    );
    s.session_id = [0x11; 32];
    s
}

async fn build_handler() -> (ShamirDbHandler, Rc<dyn FieldResolver>, ScopeTable) {
    let shamir = ShamirDb::init_memory().await.expect("init shamir");
    // `create_db`/`add_repo` (System-owned) persist ResourceMeta::owned_enforced
    // (owner-only 0o700) rather than the old open 0o777 default. `fixture_session()`
    // below is a regular ("alice") session, not a superuser, so it resolves to
    // Actor::User(principal64([0xAB; 16])) and needs ownership to pass the gate —
    // stamp the bench db/repo/table with that same actor via the `_as` variants.
    let bench_user = Actor::User(principal64([0xAB; 16]));
    shamir
        .create_db_as("app", bench_user.clone())
        .await
        .expect("create_db");
    let cfg =
        RepoConfig::new("main", BoxRepoFactory::in_memory()).add_table(TableConfig::new("items"));
    shamir
        .add_repo_as("app", cfg, bench_user)
        .await
        .expect("add repo");
    let (resolver, scope) = live_scope(&shamir, &["id", "qty"]).await;
    (ShamirDbHandler::new(Arc::new(shamir)), resolver, scope)
}

fn encode(req: &DbRequest) -> Vec<u8> {
    wire_encode(req).expect("encode req")
}

fn decode(bytes: &[u8]) -> DbResponse {
    wire_decode(bytes).expect("decode response")
}

fn tx_begin_bytes() -> Vec<u8> {
    encode(&DbRequest::TxBegin {
        query_version: shamir_server::version::CURRENT_QUERY_LANG_VERSION,
        db: "app".into(),
        repo: "main".into(),
        isolation: None,
    })
}

/// Build a `TxExecute` payload with `n` upserts via the typed batch
/// builder — no hand-assembled query shape.
fn tx_execute_bytes(
    tx_handle: u64,
    n: usize,
    resolver: &Rc<dyn FieldResolver>,
    scope: &ScopeTable,
) -> Vec<u8> {
    let mut b = Batch::new();
    b.id(1);
    b.scopes([scope.clone()]);
    b.return_only(std::iter::empty::<String>());
    for i in 0..n {
        let id = format!("k{i}");
        b.try_upsert(
            format!("s{i}"),
            upsert("items")
                .scoped(resolver.clone())
                .key(doc! { "id" => id.as_str() })
                .value(doc! { "id" => id.clone(), "qty" => i as i64 }),
        )
        .unwrap();
    }
    encode(&DbRequest::TxExecute {
        query_version: shamir_server::version::CURRENT_QUERY_LANG_VERSION,
        db: "app".into(),
        tx_handle,
        batch: b.build(),
    })
}

fn tx_commit_bytes(tx_handle: u64) -> Vec<u8> {
    encode(&DbRequest::TxCommit {
        query_version: shamir_server::version::CURRENT_QUERY_LANG_VERSION,
        visibility_wait: None,
        db: "app".into(),
        tx_handle,
    })
}

fn tx_rollback_bytes(tx_handle: u64) -> Vec<u8> {
    encode(&DbRequest::TxRollback {
        db: "app".into(),
        tx_handle,
    })
}

/// Drive `handle()` once and return the decoded response.
async fn call(handler: &ShamirDbHandler, session: &Session, bytes: &[u8]) -> DbResponse {
    let raw = handler
        .handle(session, bytes, &ConnectionServices::without_push(0))
        .await
        .expect("handle ok");
    decode(&raw)
}

/// Extract a `tx_handle` from a `TxOpened` response.
fn expect_tx_handle(resp: DbResponse) -> u64 {
    match resp {
        DbResponse::TxOpened { tx_handle, .. } => tx_handle,
        other => panic!("expected TxOpened, got {other:?}"),
    }
}

fn setup_block_on<T>(fut: impl std::future::Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(fut)
}

// ---------------------------------------------------------------------------
// Group 2 setup: live server + SCRAM connect helpers
// ---------------------------------------------------------------------------

/// Wall-clock setup that spawns a live server and returns
/// `(handle, addr, tempdir, password)`. The `TempDir` is returned so its
/// lifetime extends across the whole bench — dropping it deletes the
/// data dir out from under the running server.
async fn setup_live_server() -> (
    shamir_server::server::ServerHandle,
    std::net::SocketAddr,
    TempDir,
    Vec<u8>,
) {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let temp = TempDir::new().expect("tempdir");
    let password = b"bench-admin-password".to_vec();

    // Bench-only: bump the per-subnet auth_init rate limit well above
    // the 10/s default so iterations don't get throttled.
    let mut config = common::make_test_config(&temp, "127.0.0.1:0");
    config.security.auth_init_rate_per_second = 100_000;

    let handle = shamir_server::server::ServerLauncher {
        config,
        node_mode: Default::default(),
        bootstrap: shamir_server::server::BootstrapMode::Password {
            username: "admin".into(),
            password: Zeroizing::new(password.clone()),
        },
    }
    .launch()
    .await
    .expect("launcher boot");
    let addr = handle.first_tls_exporter_addr().expect("bound");
    (handle, addr, temp, password)
}

async fn connect_client(addr: std::net::SocketAddr, password: &[u8]) -> Client {
    Client::connect(ConnectOptions {
        addr,
        server_name: "localhost".to_string(),
        username: "admin".to_string(),
        password: Zeroizing::new(password.to_vec()),
        accept_new_host: true,
        trusted_pin: None,
        connect_timeout: None,
        handshake_timeout: None,
        request_timeout: None,
    })
    .await
    .expect("connect")
}

fn main() {
    // Best-effort tracing init for diagnosing setup; ignore the
    // "already initialised" error when re-run.
    let _ = tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("warn")),
        )
        .try_init();

    let mut h = Harness::new("wire_latencies", env!("CARGO_MANIFEST_DIR"));

    // -----------------------------------------------------------------
    // Group 1: interactive_tx_lifecycle
    // -----------------------------------------------------------------
    {
        let (handler, resolver, scope) = setup_block_on(build_handler());
        let handler = Arc::new(handler);
        let session = Arc::new(fixture_session());

        // -- begin_only: cost of opening a tx, then rolling back so the
        //    registry stays empty. We must drain the handle to avoid an
        //    unbounded leak across thousands of iterations.
        {
            let handler = handler.clone();
            let session = session.clone();
            let begin_bytes = tx_begin_bytes();
            h.bench_async("interactive_tx_lifecycle/begin_only", move || {
                let handler = handler.clone();
                let session = session.clone();
                let begin_bytes = begin_bytes.clone();
                async move {
                    let resp = call(&handler, &session, black_box(&begin_bytes)).await;
                    let tx = expect_tx_handle(resp);
                    // Drop the tx via rollback — cheap and keeps the
                    // registry from growing. The bench targets BEGIN
                    // cost; the rollback adds a constant offset.
                    let rb = tx_rollback_bytes(tx);
                    let r = call(&handler, &session, &rb).await;
                    assert!(
                        matches!(&r, DbResponse::TxRolledBack { tx_handle } if *tx_handle == tx),
                        "expected TxRolledBack for tx {tx}, got {r:?}",
                    );
                    black_box(r);
                }
            });
        }

        // -- begin_execute_commit_minimal: 1 upsert.
        {
            let handler = handler.clone();
            let session = session.clone();
            let resolver = resolver.clone();
            let scope = scope.clone();
            let begin_bytes = tx_begin_bytes();
            h.bench_async(
                "interactive_tx_lifecycle/begin_execute_commit_minimal",
                move || {
                    let handler = handler.clone();
                    let session = session.clone();
                    let resolver = resolver.clone();
                    let scope = scope.clone();
                    let begin_bytes = begin_bytes.clone();
                    async move {
                        let tx = expect_tx_handle(
                            call(&handler, &session, black_box(&begin_bytes)).await,
                        );
                        let exec = tx_execute_bytes(tx, 1, &resolver, &scope);
                        let r1 = call(&handler, &session, &exec).await;
                        assert!(
                            matches!(&r1, DbResponse::TxBatch { .. }),
                            "expected TxBatch for tx {tx}, got {r1:?}",
                        );
                        black_box(&r1);
                        let c1 = tx_commit_bytes(tx);
                        let r2 = call(&handler, &session, &c1).await;
                        assert!(
                            matches!(&r2, DbResponse::TxCommitted { .. }),
                            "expected TxCommitted for tx {tx}, got {r2:?}",
                        );
                        black_box(r2);
                    }
                },
            );
        }

        // -- begin_execute_n_commit: 10 upserts in a single execute.
        {
            let handler = handler.clone();
            let session = session.clone();
            let resolver = resolver.clone();
            let scope = scope.clone();
            let begin_bytes = tx_begin_bytes();
            h.bench_async(
                "interactive_tx_lifecycle/begin_execute_n_commit",
                move || {
                    let handler = handler.clone();
                    let session = session.clone();
                    let resolver = resolver.clone();
                    let scope = scope.clone();
                    let begin_bytes = begin_bytes.clone();
                    async move {
                        let tx = expect_tx_handle(
                            call(&handler, &session, black_box(&begin_bytes)).await,
                        );
                        let exec = tx_execute_bytes(tx, 10, &resolver, &scope);
                        let r1 = call(&handler, &session, &exec).await;
                        assert!(
                            matches!(&r1, DbResponse::TxBatch { .. }),
                            "expected TxBatch for tx {tx}, got {r1:?}",
                        );
                        black_box(&r1);
                        let c1 = tx_commit_bytes(tx);
                        let r2 = call(&handler, &session, &c1).await;
                        assert!(
                            matches!(&r2, DbResponse::TxCommitted { .. }),
                            "expected TxCommitted for tx {tx}, got {r2:?}",
                        );
                        black_box(r2);
                    }
                },
            );
        }
    }

    // -----------------------------------------------------------------
    // Group 2: handshake_paths — full SCRAM connect vs reconnect fast-path
    // -----------------------------------------------------------------
    //
    // `handle`/`_temp` are declared in `main`'s own scope (not a nested
    // block) and torn down only after `h.run()` at the bottom of this
    // function. `Harness::bench_async`/`bench_batched_async` only
    // REGISTER closures here — they don't execute them; execution happens
    // inside `h.run()`. A nested block that shuts the server down before
    // `h.run()` runs tears it down before any registered closure ever
    // connects, so every `full_scram_connect`/`reconnect_fast_path` call
    // hits a dead listener (`ConnectionRefused`).
    //
    // `setup_live_server()` (and the pinned-hash capture below) run on a
    // dedicated PERSISTENT runtime (`server_rt`), NOT `setup_block_on`'s
    // disposable per-call one. `ServerLauncher::launch()` spawns the
    // accept-loop tasks via `tokio::spawn` onto whichever runtime is
    // current at the call site; `setup_block_on` builds a throwaway
    // current-thread runtime and drops it the instant `block_on` returns,
    // which aborts every task spawned on it — including those accept
    // loops and the `TcpListener` they own. The listener socket dies (and
    // every subsequent connect gets `ConnectionRefused`) the moment
    // `setup_live_server()` returns, well before any registered
    // `full_scram_connect`/`reconnect_fast_path` closure runs. `server_rt`
    // stays alive until after `h.run()` so the accept loops keep running
    // for the whole bench.
    // Multi-thread, NOT `new_current_thread()`: a current-thread runtime
    // only polls tasks spawned via `tokio::spawn` while a `block_on` call
    // is actively driving it on that one thread — the accept-loop tasks
    // `launch()` spawns would go unpolled (and every client connect would
    // hang forever on the TLS handshake, since the kernel completes the
    // bare TCP 3-way handshake via backlog regardless) the instant this
    // setup's `block_on` call returns, until the next explicit `block_on`.
    // A multi-thread runtime keeps worker threads polling spawned tasks
    // continuously, independent of any particular `block_on` call.
    let server_rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("server_rt");
    let (handle, addr, _temp, password) = server_rt.block_on(setup_live_server());
    let password = Arc::new(password);
    {
        // -- full_scram_connect: Argon2id-bound.
        {
            let password = password.clone();
            h.bench_async("handshake_paths/full_scram_connect", move || {
                let password = password.clone();
                async move {
                    let client = connect_client(addr, &password).await;
                    black_box(&client);
                    client.close().await;
                }
            });
        }

        // -- reconnect_fast_path: skip Argon2id.
        //
        // A reconnect retires the previous session handle, so each measured
        // iteration gets its own SCRAM session from the untimed setup phase.
        {
            let password = password.clone();
            h.bench_batched_async(
                "handshake_paths/reconnect_fast_path",
                move || {
                    let password = password.clone();
                    async move {
                        let client = connect_client(addr, &password).await;
                        client.ping().await.expect("setup ping");
                        client
                    }
                },
                move |first| async move {
                    let client = first
                        .reconnect(ReconnectOptions {
                            addr,
                            server_name: "localhost".to_string(),
                            connect_timeout: None,
                            handshake_timeout: None,
                            request_timeout: None,
                        })
                        .await
                        .expect("reconnect");
                    black_box(&client);
                    client.close().await;
                },
            );
        }
    }

    h.run();

    // Tear the server down explicitly, after every registered closure has
    // actually run, so the data dir is released before the `TempDir` drop
    // (at the end of `main`) tries to remove it. Run on `server_rt` (not
    // `setup_block_on`'s throwaway runtime) since the accept-loop tasks
    // `shutdown()` cancels/joins were themselves spawned on `server_rt`.
    server_rt.block_on(handle.shutdown());
}

async fn live_scope(shamir: &ShamirDb, fields: &[&str]) -> (Rc<dyn FieldResolver>, ScopeTable) {
    let db = shamir.get_db("app").expect("db exists");
    let repo = db.get_repo("main").expect("repo exists");
    let permit = repo.write_domain().admit().await.expect("write admission");
    let fence = repo
        .dictionary_incarnation_admitted(&permit)
        .await
        .expect("dictionary fence");
    let mgr = repo.repo_interner().await.expect("repo interner");
    let interner = mgr.get().await.expect("interner");
    let mut dict = LocalFieldDictionary::new();
    for field in fields {
        let key = interner
            .touch_ind(field)
            .unwrap_or_else(|e| panic!("interner touch {field:?}: {e}"))
            .into_key();
        let id = FieldId::new(key.id()).expect("interner issued a zero id");
        dict.touch(field, id).expect("dictionary touch failed");
    }
    (
        Rc::new(dict),
        ScopeTable {
            repo: "main".to_string(),
            incarnation: fence.incarnation.to_vec(),
        },
    )
}
