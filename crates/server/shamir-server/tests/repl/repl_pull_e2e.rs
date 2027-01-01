//! R0-c — end-to-end replication pull over loopback TLS + SCRAM.
//!
//! Spins up a real `ServerLauncher` against a `TempDir`, then drives the
//! full wire path (TLS 1.3 + SCRAM-Argon2id + `RequestEnvelope`/
//! `ResponseEnvelope`) to prove that `DbRequest::Repl` travels over the
//! real protocol and comes back as `DbResponse::Repl`.
//!
//! Scenarios (REPLICATION §5):
//!   A. **Deny-by-default** — a SCRAM user WITHOUT the `replicator` role
//!      sends `ReplHello` and is rejected with `code == "bad_role"`. This
//!      is the security-critical core: the role gate is enforced on the
//!      real wire path, not only in unit tests.
//!   B. **Happy-path** — `ReplHello` advertises `app/main` with
//!      `current_version > 0`; `ReplPull` returns encoded changelog
//!      events emitted by real upserts.
//!   C. **Long-poll** — `ReplPull` on an empty tail with `wait_ms: Some(200)`
//!      returns promptly (does not hang).
//!
//! Access path: admin `chmod`s db + repo + table to `0o777` (the explicit
//! OPEN pattern proven by `permission_e2e/main.rs` Scenario 3) so the
//! `replicator`-role user gains per-repo `Read` via the normal Shomer DAC
//! path — NOT a superuser-bypass fallback. Per-repo authz (the
//! `denied_repo` branch in `repl_handler`) is covered by the R0-b unit
//! tests; this e2e focuses on the wire-level `Hello`/`Pull` path + the
//! role gate.

use crate::common;

use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use shamir_query_types::admin::DictionaryReceipt;
use shamir_query_types::read::receipts::TypedReplyDto;
use shamir_query_types::read::{OpSlot, QueryRecord};
use shamir_query_types::wire::codec::wire_decode;
use shamir_query_types::wire::replicated::ReplicatedEvent as WireReplicatedEvent;
use shamir_query_types::wire::WireFaultCode;
use tempfile::TempDir;
use tokio::io::{split, AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;

use shamir_connect::client::handshake::{HandshakeBuilder, ServerAuthOk};
use shamir_connect::common::envelope::ResponseEnvelope;
use shamir_connect::common::types::{BindingMode, ProtocolVersion, TransportKind};
use shamir_connect::common::username::NormalizedUsername;

use shamir_scram_test_support::{decode_auth_ok, Activation, Binding, HeldSession};
use shamir_test_diag::FlakeGuard;

use shamir_transport_tcp::framing::{read_frame, write_frame, MAX_FRAME_SIZE_DEFAULT};
use shamir_transport_tcp::tls::{
    extract_tls_exporter, make_client_config_app_authenticated, AppLayerServerAuth,
};

use shamir_query_types::wire::repl::{ReplRepoInfo, ReplRequest, ReplResponse};

use shamir_server::db_handler::{DbRequest, DbResponse};
use shamir_server::version::CURRENT_QUERY_LANG_VERSION;

// ---------------------------------------------------------------------------
// Wire-frame mirrors of the auth_init / challenge / client_proof / auth_ok
// envelopes. Cargo gives every `tests/*.rs` its own crate, so each file
// keeps a local copy of these structs (mirrors `mvp_e2e.rs` /
// `permission_e2e/main.rs`).
// ---------------------------------------------------------------------------

#[derive(Serialize, Deserialize)]
struct WireAuthInit {
    user: String,
    #[serde(with = "serde_bytes")]
    client_nonce: Vec<u8>,
    binding_mode: u8,
    version: u8,
}

#[derive(Serialize, Deserialize)]
struct WireClientProof {
    #[serde(with = "serde_bytes")]
    client_proof: Vec<u8>,
}

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

/// Send `req`, read back the decoded `DbResponse`, echoing `request_id`.
async fn roundtrip<R, W>(
    req: &DbRequest,
    sid: HeldSession,
    next_rid: &mut u32,
    w: &mut W,
    r: &mut R,
) -> DbResponse
where
    R: tokio::io::AsyncRead + Unpin,
    W: tokio::io::AsyncWrite + Unpin,
{
    let bytes = shamir_query_types::wire::codec::wire_encode(req).expect("encode req");
    let rid = *next_rid;
    *next_rid += 1;
    write_frame(w, &sid.request(rid, bytes))
        .await
        .expect("send request");
    let resp_bytes = tokio::time::timeout(
        common::timeouts::SERVER_RESPONSE_TIMEOUT,
        read_frame(r, MAX_FRAME_SIZE_DEFAULT),
    )
    .await
    .expect("response within 120s")
    .expect("read response");
    let resp_envelope = ResponseEnvelope::from_msgpack(&resp_bytes).expect("response envelope");
    assert_eq!(resp_envelope.request_id, Some(rid), "request_id echoed");
    shamir_query_types::wire::codec::wire_decode(&resp_envelope.res).expect("decode DbResponse")
}

/// The delivered `sku`/`qty` repo dictionary scope, built through the real
/// numeric op-60 dump and op-61 touch replies (server-issued incarnation and
/// field ids; never stub ids the server interner does not know).
async fn repo_dictionary<R, W>(
    db: &str,
    repo: &str,
    sid: HeldSession,
    next_rid: &mut u32,
    w: &mut W,
    r: &mut R,
) -> std::rc::Rc<dyn shamir_query_builder::dict::FieldResolver>
where
    R: tokio::io::AsyncRead + Unpin,
    W: tokio::io::AsyncWrite + Unpin,
{
    const FIELDS: [&str; 2] = ["sku", "qty"];
    let mut dump_batch = shamir_query_builder::batch::Batch::new();
    dump_batch.id(20);
    dump_batch.op(
        "dump",
        shamir_query_builder::ddl::interner_dump().repo(repo),
    );
    let req = DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: db.into(),
        batch: dump_batch.build(),
    };
    let resp = roundtrip(&req, sid, next_rid, w, r).await;
    let DbResponse::Batch { response } = resp else {
        panic!("interner dump: {resp:?}");
    };
    let record = response
        .results
        .get(&OpSlot(0))
        .and_then(|result| result.records.first())
        .expect("interner dump returned a record");
    let QueryRecord::TypedReply(dto) = record else {
        panic!("interner dump must arrive as the typed DictionaryReceipt, got {record:?}");
    };
    let TypedReplyDto::DictionaryReceipt(DictionaryReceipt::Dump(dump)) = &**dto else {
        panic!("interner dump reply mismatch: {dto:?}");
    };

    let mut touch_batch = shamir_query_builder::batch::Batch::new();
    touch_batch.id(21);
    touch_batch.op(
        "touch",
        shamir_query_builder::ddl::interner_touch(FIELDS.iter().copied())
            .repo(repo)
            .incarnation(dump.incarnation),
    );
    let req = DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: db.into(),
        batch: touch_batch.build(),
    };
    let resp = roundtrip(&req, sid, next_rid, w, r).await;
    let DbResponse::Batch { response } = resp else {
        panic!("interner touch: {resp:?}");
    };
    let record = response
        .results
        .get(&OpSlot(0))
        .and_then(|result| result.records.first())
        .expect("interner touch returned a record");
    let QueryRecord::TypedReply(dto) = record else {
        panic!("interner touch must arrive as the typed DictionaryReceipt, got {record:?}");
    };
    let TypedReplyDto::DictionaryReceipt(DictionaryReceipt::Touch(touch)) = &**dto else {
        panic!("interner touch reply mismatch: {dto:?}");
    };
    assert_eq!(
        touch.incarnation, dump.incarnation,
        "dictionary incarnation moved between dump and touch"
    );
    assert_eq!(
        touch.ids.len(),
        FIELDS.len(),
        "touch returns one id per requested name"
    );

    let mut entries: Vec<(u64, String)> = dump
        .entries
        .iter()
        .filter(|entry| !touch.ids.contains(&entry.0) && !FIELDS.contains(&entry.1.as_str()))
        .cloned()
        .collect();
    for (name, id) in FIELDS.iter().zip(&touch.ids) {
        entries.push((*id, (*name).to_string()));
    }
    std::rc::Rc::new(
        shamir_query_builder::RepoDictionaryScope::from_entries(repo, dump.incarnation, &entries)
            .expect("delivered dictionary is a bijection"),
    )
}

type HalfStream = tokio_rustls::client::TlsStream<TcpStream>;

/// Full TLS + SCRAM-Argon2id login. Returns `(session, read, write, next_rid)`.
async fn scram_login(
    server_addr: std::net::SocketAddr,
    username: &str,
    password: &[u8],
) -> (
    HeldSession,
    tokio::io::ReadHalf<HalfStream>,
    tokio::io::WriteHalf<HalfStream>,
    u32,
) {
    let norm_username = NormalizedUsername::from_raw(username).expect("username");

    let client_cfg =
        make_client_config_app_authenticated(AppLayerServerAuth::exporter_bound()).unwrap();
    let connector = TlsConnector::from(client_cfg);
    let server_name = rustls::pki_types::ServerName::try_from("localhost").unwrap();
    let tcp = TcpStream::connect(server_addr).await.expect("tcp connect");
    let tls = connector
        .connect(server_name, tcp)
        .await
        .expect("tls handshake");
    let exporter = extract_tls_exporter(&tls).expect("client exporter");

    let hs = HandshakeBuilder::new(norm_username, TransportKind::Tcp, BindingMode::TlsExporter)
        .tls_exporter(exporter)
        .accept_new_host(true)
        .build()
        .expect("handshake builder");

    let (mut r, mut w) = split(tls);

    // auth_init
    let init = hs.auth_init_version(ProtocolVersion(2));
    let init_wire = WireAuthInit {
        user: init.user,
        client_nonce: init.client_nonce.to_vec(),
        binding_mode: init.binding_mode,
        version: init.version,
    };
    write_frame(&mut w, &rmp_serde::to_vec(&init_wire).unwrap())
        .await
        .expect("send auth_init");

    // challenge
    let ch_bytes = read_frame(&mut r, MAX_FRAME_SIZE_DEFAULT)
        .await
        .expect("read challenge");
    let challenge = common::decode_signed_challenge(&ch_bytes, &hs);

    // derive + send proof
    let mut password_buf = password.to_vec();
    let (proof, derived, am) = hs
        .process_challenge_version(&challenge, &mut password_buf, ProtocolVersion(2))
        .expect("process challenge");
    let proof_wire = WireClientProof {
        client_proof: proof.to_vec(),
    };
    write_frame(&mut w, &rmp_serde::to_vec(&proof_wire).unwrap())
        .await
        .expect("send proof");

    // auth_ok
    let ok_bytes = read_frame(&mut r, MAX_FRAME_SIZE_DEFAULT)
        .await
        .expect("read auth_ok");
    let ok_wire = decode_auth_ok(&ok_bytes).unwrap();

    let mut sig32 = [0u8; 32];
    sig32.copy_from_slice(&ok_wire.server_signature);
    let mut pub32 = [0u8; 32];
    pub32.copy_from_slice(&ok_wire.server_pub_key);
    let mut id_sig = [0u8; 64];
    id_sig.copy_from_slice(&ok_wire.identity_sig);
    let mut session_id = [0u8; 32];
    session_id.copy_from_slice(&ok_wire.session_id);

    let auth_ok = ServerAuthOk {
        server_signature: sig32,
        server_pub_key: pub32,
        identity_sig: id_sig,
        session_id,
        expires_at_ns: ok_wire.expires_at_ns,
        resumption_ticket: None,
        resumption_expires_at_ns: None,
        rotation_in_progress: None,
        kdf_upgrade_required: None,
    };

    hs.process_auth_ok(&auth_ok, &derived, &am, |_pin| {})
        .expect("process auth_ok");

    let session = Activation::new(
        &derived.client_key,
        &am,
        session_id,
        Binding {
            transport: TransportKind::Tcp,
            mode: BindingMode::TlsExporter,
            exporter,
        },
    )
    .run(&mut r, &mut w)
    .await;

    (session, r, w, 1)
}

/// Graceful socket teardown.
async fn cleanup(w: &mut (impl AsyncWriteExt + Unpin), r: &mut (impl AsyncReadExt + Unpin)) {
    let _ = w.shutdown().await;
    let mut tmp = [0u8; 1];
    let _ = r.read(&mut tmp).await;
}

/// Build a `create_db` request issued against `default`.
fn create_db_req(db_name: &str) -> DbRequest {
    let mut b = shamir_query_builder::batch::Batch::new();
    b.id(1);
    b.create_db("mk", shamir_query_builder::ddl::create_db(db_name));
    DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: "default".into(),
        batch: b.build(),
    }
}

/// Build a `create_repo` + `create_table` request.
fn create_repo_table_req(db_name: &str, repo: &str, table: &str) -> DbRequest {
    let mut b = shamir_query_builder::batch::Batch::new();
    b.id(2);
    b.create_repo("mr", shamir_query_builder::ddl::create_repo(repo));
    b.create_table("tb", shamir_query_builder::ddl::create_table(table));
    DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: db_name.into(),
        batch: b.build(),
    }
}

/// `chmod` a db / repo / table to `mode` — used to OPEN (0o777) the
/// access path for the non-superuser `replicator` session. `session_id`
/// is the signing session's bearer token — chmod is HMAC-gated (task #542).
fn chmod_req(
    session_id: HeldSession,
    db: &str,
    repo: Option<&str>,
    table: Option<&str>,
    mode: u16,
) -> DbRequest {
    let mut b = shamir_query_builder::batch::Batch::new();
    b.id(3);
    let res = match (repo, table) {
        (Some(r), Some(t)) => shamir_query_builder::ddl::res::table(db, r, t),
        (Some(r), None) => shamir_query_builder::ddl::res::store(db, r),
        _ => shamir_query_builder::ddl::res::database(db),
    };
    let key = shamir_query_types::hmac::derive_session_hmac_key(&session_id);
    let op = shamir_query_types::batch::BatchOp::Chmod(shamir_query_types::admin::ChmodOp {
        chmod: res.clone(),
        mode,
        hmac: None,
    });
    let tag = shamir_query_types::hmac::compute_tag_hex(
        &key,
        &shamir_query_types::hmac::canonical_batch_op(db, &op).expect("chmod canonical form"),
    );
    b.chmod(
        "cm",
        shamir_query_builder::ddl::chmod(res, mode)
            .hmac(tag)
            .build()
            .expect("build signed chmod"),
    );
    DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: db.into(),
        batch: b.build(),
    }
}

/// `ReplHello` request.
fn repl_hello(node_id: &str) -> DbRequest {
    DbRequest::Repl(ReplRequest::Hello {
        proto_ver: 1,
        node_id: node_id.into(),
        capabilities: None,
    })
}

/// `ReplPull` request.
fn repl_pull(
    db: &str,
    repo: &str,
    from_version: u64,
    limit: u32,
    wait_ms: Option<u32>,
) -> DbRequest {
    DbRequest::Repl(ReplRequest::Pull {
        db: db.into(),
        repo: repo.into(),
        from_version,
        limit,
        wait_ms,
        capabilities: None,
    })
}

// ---------------------------------------------------------------------------
// Scenario A — deny-by-default over the wire.
// ---------------------------------------------------------------------------

/// A SCRAM user WITHOUT the `replicator` role sends `ReplHello` over a
/// real TLS+SCRAM session and is rejected with `code == "bad_role"`.
///
/// This is the security-critical core of R0-c: the role gate fires on the
/// live wire path (not just in unit tests). The request reaches the
/// handler via `DbRequest::Repl`, is dispatched into `handle_repl`, and
/// the `bad_role` reply travels back as `DbResponse::Repl(ReplResponse::Error)`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn repl_deny_by_default_no_replicator_role() {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();

    let temp = TempDir::new().expect("tempdir");
    let admin_pw = b"admin-password".to_vec();
    let handle = common::spawn_ephemeral(&temp, &admin_pw).await;
    let server_addr = handle.first_tls_exporter_addr().expect("bound address");

    // --- Admin: create a plain user with NO roles. ---
    let (admin_sid, mut admin_r, mut admin_w, mut admin_rid) =
        scram_login(server_addr, "admin", &admin_pw).await;

    let plain_pw = b"plain-password".to_vec();
    let plain_roles: Vec<String> = vec![];
    let unsigned = DbRequest::CreateScramUser {
        name: "plain".into(),
        password: String::from_utf8(plain_pw.clone()).expect("utf8").into(),
        roles: plain_roles.clone(),
        hmac: None,
    };
    let plain_tag = shamir_query_types::hmac::compute_tag_hex(
        &shamir_query_types::hmac::derive_session_hmac_key(&admin_sid),
        &shamir_query_types::hmac::canonical_db_request(&unsigned)
            .expect("create-scram canonical form"),
    );
    let resp = roundtrip(
        &DbRequest::CreateScramUser {
            name: "plain".into(),
            password: String::from_utf8(plain_pw.clone()).expect("utf8").into(),
            roles: plain_roles,
            hmac: Some(plain_tag),
        },
        admin_sid,
        &mut admin_rid,
        &mut admin_w,
        &mut admin_r,
    )
    .await;
    assert!(
        matches!(resp, DbResponse::UserCreated { .. }),
        "create plain user: {:?}",
        resp,
    );

    // --- plain: TLS+SCRAM login, then ReplHello → bad_role. ---
    let (plain_sid, mut plain_r, mut plain_w, mut plain_rid) =
        scram_login(server_addr, "plain", &plain_pw).await;

    let resp = roundtrip(
        &repl_hello("n1"),
        plain_sid,
        &mut plain_rid,
        &mut plain_w,
        &mut plain_r,
    )
    .await;

    match resp {
        DbResponse::Repl(ReplResponse::Error {
            leader_epoch,
            fault_code,
        }) => {
            assert_eq!(leader_epoch, 1, "default leader_epoch is 1");
            assert_eq!(
                fault_code,
                WireFaultCode::AccessDenied,
                "deny-by-default: {fault_code:?}"
            );
        }
        other => panic!("expected Repl(Error(bad_role)), got: {other:?}"),
    }

    cleanup(&mut plain_w, &mut plain_r).await;
    cleanup(&mut admin_w, &mut admin_r).await;
    handle.shutdown().await;
}

// ---------------------------------------------------------------------------
// Scenario B — happy-path: Hello + Pull with real changelog events.
// ---------------------------------------------------------------------------

/// Admin creates `app/main/items`, OPENs the access path (0o777 on db +
/// repo + table) so a non-superuser `replicator`-role session can read
/// it, writes rows (which emit changelog events on tx-commit), then the
/// `replicator` session:
///   1. `ReplHello` → `leader_epoch == 1`, `repos` contains `app/main`
///      with `current_version > 0`.
///   2. `ReplPull { from_version: 0 }` → numeric `Vec<ReplicatedEvent>` frames
///      containing changes on `items`, `current_version > 0`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn repl_hello_and_pull_with_events() {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let guard = FlakeGuard::new("repl_hello_and_pull_with_events");

    let temp = TempDir::new().expect("tempdir");
    let admin_pw = b"admin-password".to_vec();
    let handle = common::spawn_ephemeral(&temp, &admin_pw).await;
    let server_addr = handle.first_tls_exporter_addr().expect("bound address");

    let (admin_sid, mut admin_r, mut admin_w, mut admin_rid) =
        scram_login(server_addr, "admin", &admin_pw).await;

    let db = "app";
    let repo = "main";
    let table = "items";

    // --- Admin: create db + repo + table. ---
    let resp = roundtrip(
        &create_db_req(db),
        admin_sid,
        &mut admin_rid,
        &mut admin_w,
        &mut admin_r,
    )
    .await;
    assert!(
        matches!(resp, DbResponse::Batch { .. }),
        "create_db: {resp:?}"
    );

    let resp = roundtrip(
        &create_repo_table_req(db, repo, table),
        admin_sid,
        &mut admin_rid,
        &mut admin_w,
        &mut admin_r,
    )
    .await;
    assert!(matches!(resp, DbResponse::Batch { .. }), "setup: {resp:?}");

    // --- Admin: OPEN db + repo + table (0o777) so the `replicator`-role
    //     session (created below) can read via the normal Shomer DAC path.
    //     This is NOT a superuser-bypass — it is the explicit OPEN pattern
    //     proven by `permission_e2e/main.rs` Scenario 3. ---
    for (r, t) in [(None, None), (Some(repo), None), (Some(repo), Some(table))] {
        let resp = roundtrip(
            &chmod_req(admin_sid, db, r, t, 0o777),
            admin_sid,
            &mut admin_rid,
            &mut admin_w,
            &mut admin_r,
        )
        .await;
        assert!(
            matches!(resp, DbResponse::Batch { .. }),
            "chmod open: {resp:?}"
        );
    }

    let dict = repo_dictionary(
        db,
        repo,
        admin_sid,
        &mut admin_rid,
        &mut admin_w,
        &mut admin_r,
    )
    .await;

    // --- Admin: write rows (each upsert commits → emits a changelog
    //     event). The journal writer is async, so we poll a ReplPull until
    //     events land. ---
    for i in 0..3u64 {
        let sku = format!("X{i}");
        let mut wb = shamir_query_builder::batch::Batch::new();
        wb.id(100 + i);
        wb.transactional();
        wb.try_upsert(
            "ins",
            shamir_query_builder::write::upsert(table)
                .scoped(dict.clone())
                .key(shamir_query_builder::doc! { "sku" => sku.clone() })
                .value(shamir_query_builder::doc! { "sku" => sku, "qty" => i as i64 }),
        )
        .unwrap();
        let req = DbRequest::Execute {
            query_version: CURRENT_QUERY_LANG_VERSION,
            db: db.into(),
            batch: wb.build(),
        };
        let resp = roundtrip(&req, admin_sid, &mut admin_rid, &mut admin_w, &mut admin_r).await;
        let DbResponse::Batch { response } = resp else {
            panic!("write {i}: {resp:?}");
        };
        let tx = response
            .transaction
            .as_ref()
            .expect("transactional write reports transaction info");
        assert!(
            tx.is_committed() && tx.error.is_none(),
            "write {i} did not commit: {tx:?}",
        );
    }

    // --- Admin: create the user, then grant the `replicator` capability
    //     flag via `SetReplicator` (task #621 — `"replicator"` is now a
    //     reserved role string; `CreateScramUser`/`update_roles` reject it,
    //     so the flag must be granted through its own wire op). ---
    let repl_pw = b"repl-password".to_vec();
    let unsigned = DbRequest::CreateScramUser {
        name: "repl".into(),
        password: String::from_utf8(repl_pw.clone()).expect("utf8").into(),
        roles: Vec::new(),
        hmac: None,
    };
    let create_tag = shamir_query_types::hmac::compute_tag_hex(
        &shamir_query_types::hmac::derive_session_hmac_key(&admin_sid),
        &shamir_query_types::hmac::canonical_db_request(&unsigned)
            .expect("create-scram canonical form"),
    );
    let resp = roundtrip(
        &DbRequest::CreateScramUser {
            name: "repl".into(),
            password: String::from_utf8(repl_pw.clone()).expect("utf8").into(),
            roles: Vec::new(),
            hmac: Some(create_tag),
        },
        admin_sid,
        &mut admin_rid,
        &mut admin_w,
        &mut admin_r,
    )
    .await;
    assert!(
        matches!(resp, DbResponse::UserCreated { .. }),
        "create repl user: {resp:?}",
    );

    let unsigned = DbRequest::SetReplicator {
        user: "repl".into(),
        on: true,
        hmac: None,
    };
    let set_repl_tag = shamir_query_types::hmac::compute_tag_hex(
        &shamir_query_types::hmac::derive_session_hmac_key(&admin_sid),
        &shamir_query_types::hmac::canonical_db_request(&unsigned)
            .expect("set-replicator canonical form"),
    );
    let resp = roundtrip(
        &DbRequest::SetReplicator {
            user: "repl".into(),
            on: true,
            hmac: Some(set_repl_tag),
        },
        admin_sid,
        &mut admin_rid,
        &mut admin_w,
        &mut admin_r,
    )
    .await;
    assert!(
        matches!(resp, DbResponse::ReplicatorSet { .. }),
        "grant replicator flag: {resp:?}",
    );

    // --- repl: login. ---
    let (repl_sid, mut repl_r, mut repl_w, mut repl_rid) =
        scram_login(server_addr, "repl", &repl_pw).await;

    // --- Hello reports the last commit; it says nothing about the journal. ---
    let mut hello_repos = Vec::new();
    for attempt in 0..3000 {
        let resp = roundtrip(
            &repl_hello("n1"),
            repl_sid,
            &mut repl_rid,
            &mut repl_w,
            &mut repl_r,
        )
        .await;
        match resp {
            DbResponse::Repl(ReplResponse::Hello {
                leader_epoch,
                repos,
            }) => {
                assert_eq!(leader_epoch, 1, "default leader_epoch is 1");
                hello_repos = repos;
                let landed = |r: &ReplRepoInfo| r.repo == repo && r.current_version > 0;
                if hello_repos.iter().any(|r| r.db == db && landed(r)) {
                    break;
                }
            }
            other => panic!("expected Repl(Hello), got: {other:?}"),
        }
        if attempt == 2999 {
            panic!("journal did not durable-land events in time; repos: {hello_repos:?}");
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    // --- Hello assertions: app/main advertised with current_version > 0. ---
    let main = hello_repos
        .iter()
        .find(|r| r.db == db && r.repo == repo)
        .expect("app/main should be advertised to repl");
    assert!(
        main.current_version > 0,
        "current_version > 0 after writes, got {}",
        main.current_version,
    );

    // --- Pull from 0 → numeric Vec<ReplicatedEvent> frames with changes on items.
    //     A page ends at the synced part of the log, so on a slow disk the first one
    //     may be empty: wait for the events as a follower does. ---
    guard.note("hello", format!("{main:?}"));
    let resp = roundtrip(
        &repl_pull(db, repo, 0, 100, Some(5_000)),
        repl_sid,
        &mut repl_rid,
        &mut repl_w,
        &mut repl_r,
    )
    .await;
    let (events_bytes, current_version, gap_at) = match resp {
        DbResponse::Repl(ReplResponse::Pull {
            leader_epoch,
            events,
            gap_at,
            current_version,
            ..
        }) => {
            assert_eq!(leader_epoch, 1);
            (events, current_version, gap_at)
        }
        other => panic!("expected Repl(Pull), got: {other:?}"),
    };

    guard.note("pull", format!("head {current_version}, gap {gap_at:?}"));
    assert!(current_version > 0, "current_version > 0 after writes");
    assert!(
        gap_at.is_none(),
        "no gap expected on a fresh journal: {gap_at:?}"
    );

    let decoded: Vec<WireReplicatedEvent> =
        wire_decode(&events_bytes).expect("Pull events are numeric frames");
    assert!(!decoded.is_empty(), "pull should return at least one event");
    assert!(
        decoded.iter().all(|e| e.repo == repo),
        "all events should target {repo}: {decoded:?}",
    );
    // Each write was a transactional upsert on `items` → at least one
    // RecordChange per event.
    assert!(
        decoded.iter().any(|e| !e.changes.is_empty()),
        "at least one event should carry record changes: {decoded:?}",
    );

    cleanup(&mut repl_w, &mut repl_r).await;
    cleanup(&mut admin_w, &mut admin_r).await;
    handle.shutdown().await;
}

// ---------------------------------------------------------------------------
// Scenario C — long-poll on an empty tail does not hang.
// ---------------------------------------------------------------------------

/// `ReplPull` with `from_version == current_version` (empty tail) and
/// `wait_ms: Some(200)` returns within a reasonable bound (~2s) with an
/// empty `events` vec. The strict 200ms is not asserted — what matters
/// is that the deadline-bounded loop in `handle_pull` terminates instead
/// of hanging forever.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn repl_long_poll_empty_tail_does_not_hang() {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();

    let temp = TempDir::new().expect("tempdir");
    let admin_pw = b"admin-password".to_vec();
    let handle = common::spawn_ephemeral(&temp, &admin_pw).await;
    let server_addr = handle.first_tls_exporter_addr().expect("bound address");

    let (admin_sid, mut admin_r, mut admin_w, mut admin_rid) =
        scram_login(server_addr, "admin", &admin_pw).await;

    let db = "app";
    let repo = "main";
    let table = "items";

    // --- Admin: create db + repo + table + OPEN + one write (so the
    //     journal has a non-zero current_version to tail past). ---
    let resp = roundtrip(
        &create_db_req(db),
        admin_sid,
        &mut admin_rid,
        &mut admin_w,
        &mut admin_r,
    )
    .await;
    assert!(
        matches!(resp, DbResponse::Batch { .. }),
        "create_db: {resp:?}"
    );

    let resp = roundtrip(
        &create_repo_table_req(db, repo, table),
        admin_sid,
        &mut admin_rid,
        &mut admin_w,
        &mut admin_r,
    )
    .await;
    assert!(matches!(resp, DbResponse::Batch { .. }), "setup: {resp:?}");

    for (r, t) in [(None, None), (Some(repo), None), (Some(repo), Some(table))] {
        let resp = roundtrip(
            &chmod_req(admin_sid, db, r, t, 0o777),
            admin_sid,
            &mut admin_rid,
            &mut admin_w,
            &mut admin_r,
        )
        .await;
        assert!(
            matches!(resp, DbResponse::Batch { .. }),
            "chmod open: {resp:?}"
        );
    }

    let dict = repo_dictionary(
        db,
        repo,
        admin_sid,
        &mut admin_rid,
        &mut admin_w,
        &mut admin_r,
    )
    .await;

    let mut wb = shamir_query_builder::batch::Batch::new();
    wb.id(200);
    wb.transactional();
    wb.try_upsert(
        "ins",
        shamir_query_builder::write::upsert(table)
            .scoped(dict)
            .key(shamir_query_builder::doc! { "sku" => "S1" })
            .value(shamir_query_builder::doc! { "sku" => "S1", "qty" => 1i64 }),
    )
    .unwrap();
    let req = DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: db.into(),
        batch: wb.build(),
    };
    let resp = roundtrip(&req, admin_sid, &mut admin_rid, &mut admin_w, &mut admin_r).await;
    let DbResponse::Batch { response } = resp else {
        panic!("seed write: {resp:?}");
    };
    let tx = response
        .transaction
        .as_ref()
        .expect("transactional write reports transaction info");
    assert!(
        tx.is_committed() && tx.error.is_none(),
        "seed write did not commit: {tx:?}",
    );

    // --- Admin: create the user, then grant the `replicator` capability
    //     flag via `SetReplicator` (task #621 — `"replicator"` is now a
    //     reserved role string; `CreateScramUser`/`update_roles` reject it,
    //     so the flag must be granted through its own wire op). ---
    let repl_pw = b"repl-password".to_vec();
    let unsigned = DbRequest::CreateScramUser {
        name: "repl".into(),
        password: String::from_utf8(repl_pw.clone()).expect("utf8").into(),
        roles: Vec::new(),
        hmac: None,
    };
    let create_tag = shamir_query_types::hmac::compute_tag_hex(
        &shamir_query_types::hmac::derive_session_hmac_key(&admin_sid),
        &shamir_query_types::hmac::canonical_db_request(&unsigned)
            .expect("create-scram canonical form"),
    );
    let resp = roundtrip(
        &DbRequest::CreateScramUser {
            name: "repl".into(),
            password: String::from_utf8(repl_pw.clone()).expect("utf8").into(),
            roles: Vec::new(),
            hmac: Some(create_tag),
        },
        admin_sid,
        &mut admin_rid,
        &mut admin_w,
        &mut admin_r,
    )
    .await;
    assert!(
        matches!(resp, DbResponse::UserCreated { .. }),
        "create repl user: {resp:?}",
    );

    let unsigned = DbRequest::SetReplicator {
        user: "repl".into(),
        on: true,
        hmac: None,
    };
    let set_repl_tag = shamir_query_types::hmac::compute_tag_hex(
        &shamir_query_types::hmac::derive_session_hmac_key(&admin_sid),
        &shamir_query_types::hmac::canonical_db_request(&unsigned)
            .expect("set-replicator canonical form"),
    );
    let resp = roundtrip(
        &DbRequest::SetReplicator {
            user: "repl".into(),
            on: true,
            hmac: Some(set_repl_tag),
        },
        admin_sid,
        &mut admin_rid,
        &mut admin_w,
        &mut admin_r,
    )
    .await;
    assert!(
        matches!(resp, DbResponse::ReplicatorSet { .. }),
        "grant replicator flag: {resp:?}",
    );

    let (repl_sid, mut repl_r, mut repl_w, mut repl_rid) =
        scram_login(server_addr, "repl", &repl_pw).await;

    // --- Long-poll an empty tail. `from_version = u64::MAX` is
    //     guaranteed past the highest possible commit version, so the
    //     journal read returns nothing and the deadline-bounded poll loop
    //     in `handle_pull` spins until `wait_ms` expires. Mirrors the
    //     R0-b unit test `long_poll_empty_tail_does_not_hang`. ---
    let start = Instant::now();
    let resp = roundtrip(
        &repl_pull(db, repo, u64::MAX, 100, Some(200)),
        repl_sid,
        &mut repl_rid,
        &mut repl_w,
        &mut repl_r,
    )
    .await;
    let elapsed = start.elapsed();

    let events_bytes = match resp {
        DbResponse::Repl(ReplResponse::Pull {
            leader_epoch,
            events,
            ..
        }) => {
            assert_eq!(leader_epoch, 1);
            events
        }
        other => panic!("expected Repl(Pull), got: {other:?}"),
    };

    let decoded: Vec<WireReplicatedEvent> =
        wire_decode(&events_bytes).expect("decode empty Pull event bytes as numeric frames");
    assert!(decoded.is_empty(), "no events expected on the empty tail");

    // The poll budget was 200ms; allow generous headroom for scheduler
    // jitter + wire RTT, but flag a real hang (> 5s).
    assert!(
        elapsed < Duration::from_secs(5),
        "long-poll should return within ~2s, took {:?}",
        elapsed,
    );

    cleanup(&mut repl_w, &mut repl_r).await;
    cleanup(&mut admin_w, &mut admin_r).await;
    handle.shutdown().await;
}
