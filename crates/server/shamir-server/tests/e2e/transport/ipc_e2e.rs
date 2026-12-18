//! Local-IPC (Unix domain socket / Windows Named Pipe) transport
//! end-to-end test.
//!
//! Regression coverage for `AcceptPath`-style IPC wiring in
//! `server_launcher/launch.rs` (`ListenerKind::Unix` early-return branch +
//! `accept_loop_ipc`) and `shamir-transport-ipc`'s `IpcListener`. Boots a
//! server with a SINGLE `kind: unix` listener, connects with a bare
//! `UnixStream` (Unix) / Named Pipe client (Windows) — no TLS at all —
//! runs a full v2 SCRAM-Argon2id handshake with `transport_kind = 0x03`,
//! `binding_mode = 0x00` / zeroed channel binding, and executes one batch
//! against the database. Mirrors `plain_tcp_e2e.rs`.

use crate::common;

use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tempfile::TempDir;
use tokio::io::{split, AsyncReadExt};

use shamir_connect::client::handshake::{HandshakeBuilder, ServerAuthOk};
use shamir_connect::common::crypto::sha256;
use shamir_connect::common::envelope::{RequestEnvelope, ResponseEnvelope};
use shamir_connect::common::types::{BindingMode, ProtocolVersion, TransportKind};
use shamir_connect::common::username::NormalizedUsername;

use shamir_transport_tcp::framing::{read_frame, write_frame, MAX_FRAME_SIZE_DEFAULT};

use shamir_query_types::read::OpSlot;
use shamir_server::db_handler::{DbRequest, DbResponse};

#[cfg(unix)]
async fn connect_ipc(addr: &str) -> impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin {
    tokio::net::UnixStream::connect(addr)
        .await
        .expect("connect unix socket")
}

#[cfg(windows)]
async fn connect_ipc(addr: &str) -> impl tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin {
    tokio::net::windows::named_pipe::ClientOptions::new()
        .open(addr)
        .expect("open named pipe")
}

// Wire-frame mirrors of the auth_init / challenge / client_proof / auth_ok
// envelopes — same shapes as `mvp_e2e.rs` / `plain_tcp_e2e.rs`.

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

#[derive(Serialize, Deserialize)]
struct WireAuthOk {
    #[serde(with = "serde_bytes")]
    server_signature: Vec<u8>,
    #[serde(with = "serde_bytes")]
    server_pub_key: Vec<u8>,
    #[serde(with = "serde_bytes")]
    identity_sig: Vec<u8>,
    #[serde(with = "serde_bytes")]
    session_id: Vec<u8>,
    expires_at_ns: u64,
    #[serde(default, with = "serde_bytes")]
    resumption_ticket: Vec<u8>,
    #[serde(default)]
    resumption_expires_at_ns: u64,
    #[serde(default)]
    server_query_version: u8,
    #[serde(default)]
    _rotation_in_progress: Option<shamir_connect::common::wire::RotationInProgressWire>,
    #[serde(default)]
    _kdf_upgrade_required: Option<bool>,
}

async fn roundtrip<R, W>(
    req: &DbRequest,
    sid: [u8; 32],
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
    let envelope = RequestEnvelope::new(sid, Some(rid), bytes);
    let envelope_bytes = envelope.to_msgpack().expect("envelope encode");
    write_frame(w, &envelope_bytes).await.expect("send request");
    let resp_bytes = tokio::time::timeout(
        Duration::from_secs(10),
        read_frame(r, MAX_FRAME_SIZE_DEFAULT),
    )
    .await
    .expect("response within 10s")
    .expect("read response");
    let resp_envelope = ResponseEnvelope::from_msgpack(&resp_bytes).expect("response envelope");
    assert_eq!(resp_envelope.request_id, Some(rid), "request_id echoed");
    shamir_query_types::wire::codec::wire_decode(&resp_envelope.res).expect("decode DbResponse")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ipc_accept_loop_scram_batch() {
    let temp = TempDir::new().expect("tempdir");
    let addr = common::ipc_test_addr(&temp);
    let password = b"correct horse battery staple".to_vec();
    let handle = common::spawn_ipc_with_password(&temp, &password, &addr).await;

    let server_addr = handle
        .first_ipc_path()
        .expect("the single unix listener must be bound")
        .to_string();

    // The legacy raw-v1 hello is refused before any application frame is sent.
    let mut raw_reader = connect_ipc(&server_addr).await;
    let raw_v1_hello = WireAuthInit {
        user: "admin".to_owned(),
        client_nonce: vec![0x51; 32],
        binding_mode: BindingMode::None.as_u8(),
        version: 1,
    };
    let mut raw_refused_bytes = Vec::new();
    {
        let (mut raw_r, mut raw_w) = split(&mut raw_reader);
        write_frame(&mut raw_w, &rmp_serde::to_vec(&raw_v1_hello).unwrap())
            .await
            .expect("send raw v1 hello");
        tokio::time::timeout(
            Duration::from_secs(10),
            raw_r.read_to_end(&mut raw_refused_bytes),
        )
        .await
        .expect("server closes raw v1 connection")
        .expect("read raw v1 refusal");
    }
    assert!(
        raw_refused_bytes.is_empty(),
        "raw v1 refusal must be EOF with no application frame or bytes"
    );

    let username = NormalizedUsername::from_raw("admin").expect("username");
    // -----------------------------------------------------------------
    // Client side: bare IPC connection, no TLS handshake at all.
    // -----------------------------------------------------------------
    let stream = connect_ipc(&server_addr).await;
    let (mut r, mut w) = split(stream);

    let pinned: Arc<std::sync::Mutex<Option<[u8; 32]>>> = Arc::new(std::sync::Mutex::new(None));
    let pinned_for_capture = pinned.clone();

    // `TransportKind::Unix` + `BindingMode::None` — no `.tls_exporter(...)`
    // call, so the builder keeps its zeroed default (matches server-side
    // `[0u8; 32]` for the IPC accept loop).
    let hs = HandshakeBuilder::new(username.clone(), TransportKind::Unix, BindingMode::None)
        .accept_new_host(true)
        .build()
        .expect("handshake builder");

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

    let ch_bytes = read_frame(&mut r, MAX_FRAME_SIZE_DEFAULT)
        .await
        .expect("read challenge");
    let challenge = common::decode_signed_challenge(&ch_bytes, &hs);

    let mut password_buf = password.clone();
    let (proof, derived, am) = hs
        .process_challenge_version(&challenge, &mut password_buf, ProtocolVersion(2))
        .expect("process challenge");

    let proof_wire = WireClientProof {
        client_proof: proof.to_vec(),
    };
    write_frame(&mut w, &rmp_serde::to_vec(&proof_wire).unwrap())
        .await
        .expect("send proof");

    let ok_bytes = read_frame(&mut r, MAX_FRAME_SIZE_DEFAULT)
        .await
        .expect("read auth_ok");
    let ok_wire: WireAuthOk = rmp_serde::from_slice(&ok_bytes).unwrap();

    let mut sig32 = [0u8; 32];
    sig32.copy_from_slice(&ok_wire.server_signature);
    let mut pub32 = [0u8; 32];
    pub32.copy_from_slice(&ok_wire.server_pub_key);
    let mut id_sig = [0u8; 64];
    id_sig.copy_from_slice(&ok_wire.identity_sig);
    let mut session_id = [0u8; 32];
    session_id.copy_from_slice(&ok_wire.session_id);

    assert!(
        !ok_wire.resumption_ticket.is_empty(),
        "server must issue a resumption ticket in auth_ok even on the unix transport",
    );

    let auth_ok = ServerAuthOk {
        server_signature: sig32,
        server_pub_key: pub32,
        identity_sig: id_sig,
        session_id,
        expires_at_ns: ok_wire.expires_at_ns,
        resumption_ticket: Some(ok_wire.resumption_ticket.clone()),
        resumption_expires_at_ns: Some(ok_wire.resumption_expires_at_ns),
        rotation_in_progress: None,
        kdf_upgrade_required: None,
    };

    let success = hs
        .process_auth_ok(&auth_ok, &derived, &am, |pin| {
            *pinned_for_capture.lock().unwrap() = Some(*pin);
        })
        .expect("process auth_ok");
    assert_eq!(success.session_id, session_id);
    let captured = pinned.lock().unwrap().expect("TOFU callback fired");
    assert_eq!(captured, sha256(&pub32));

    // -----------------------------------------------------------------
    // Post-handshake: one real batch round-trip over the IPC channel.
    // -----------------------------------------------------------------
    let mut next_rid: u32 = 1;
    let mut mk_batch = shamir_query_builder::batch::Batch::new();
    mk_batch.id(1);
    mk_batch.create_db("mk", shamir_query_builder::ddl::create_db("prod"));
    let req = DbRequest::Execute {
        query_version: shamir_server::version::CURRENT_QUERY_LANG_VERSION,
        db: "default".into(),
        batch: mk_batch.build(),
    };
    let resp = roundtrip(&req, session_id, &mut next_rid, &mut w, &mut r).await;
    match resp {
        DbResponse::Batch { response } => {
            assert!(
                response.results.contains_key(&OpSlot(0)),
                "create_db ok over unix transport"
            );
        }
        other => panic!("expected Batch, got {:?}", other),
    }

    handle.shutdown().await;
}
