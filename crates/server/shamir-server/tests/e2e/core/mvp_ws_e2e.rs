//! End-to-end test over the WebSocket transport (native WSS, binding_mode 0x01).
//!
//! Mirrors `tests/mvp_e2e.rs` but routes everything through `wss://`:
//! `tokio_tungstenite::connect_async_tls_with_config` performs the TLS
//! handshake AND the WebSocket upgrade in one step, then we drive the
//! same SCRAM flow via length-prefix-over-WS-binary framing. The TLS
//! exporter is extracted from the inner `tokio_rustls::client::TlsStream`
//! exposed by `MaybeTlsStream::Rustls`.
//!
//! What this proves:
//!   1. Server accepts a client on the WS listener (`kind=ws +
//!      profile=tls_exporter`, path `/shamir/v1`).
//!   2. The Framer abstraction in `crate::framer` correctly drives WS
//!      frames through `connection::handle_connection` — same `auth_init`
//!      / `challenge` / `client_proof` / `auth_ok` ceremony as TCP.
//!   3. Post-handshake `RequestEnvelope` / `ResponseEnvelope` round-trip
//!      works over WS just like over TCP.
//!   4. Channel binding (TLS exporter) is extracted on the client side
//!      from the underlying TLS stream BEFORE WS frames start, mirroring
//!      what the server-side `accept_loop_ws_native` does.
//!
//! WS framing reuses `shamir_transport_ws::framing::{ws_send, ws_recv_into}`
//! — exactly what `WsFramer` does on the server side.

use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use shamir_query_types::read::OpSlot;
use tempfile::TempDir;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::{Connector, MaybeTlsStream};
use zeroize::Zeroizing;

use shamir_connect::client::handshake::{HandshakeBuilder, ServerAuthOk};
use shamir_connect::common::envelope::ResponseEnvelope;
use shamir_connect::common::types::{BindingMode, ProtocolVersion, TransportKind};
use shamir_connect::common::username::NormalizedUsername;

use shamir_scram_test_support::{decode_auth_ok, Activation, Binding};

use shamir_transport_tcp::tls::{
    extract_tls_exporter, make_client_config_app_authenticated, AppLayerServerAuth,
};
use shamir_transport_ws::framing::{ws_recv_into, ws_send, MAX_WS_FRAME_SIZE};

use shamir_server::config::{
    Config, KdfConfig, ListenerConfig, ListenerKind, LoggingConfig, ProfileKind, TlsConfig,
};
use shamir_server::db_handler::{DbRequest, DbResponse};
use shamir_server::server::{BootstrapMode, ServerLauncher};

// --------------------------------------------------------------------------
// Wire frames (mirror connection.rs's `wire` mod, transport-binding-local).
// --------------------------------------------------------------------------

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

// --------------------------------------------------------------------------
// Fixtures
// --------------------------------------------------------------------------

fn fast_kdf() -> KdfConfig {
    KdfConfig {
        memory_kb: 19_456,
        time: 2,
        parallelism: 1,
        argon2_version: 0x13,
    }
}

fn make_test_config(temp: &TempDir) -> Config {
    let data_dir = temp.path().to_path_buf();
    Config {
        durability: Default::default(),
        transactions: Default::default(),
        read_cache: Default::default(),
        data_dir: data_dir.clone(),
        logging: LoggingConfig {
            level: "warn".into(),
            slow_query_threshold_ms: 0,
            file: None,
            flush_interval_ms: 2000,
        },
        kdf_defaults: fast_kdf(),
        argon2_concurrent_max: 4,
        listeners: vec![ListenerConfig {
            kind: ListenerKind::Ws,
            addr: "127.0.0.1:0".to_string(),
            profile: Some(ProfileKind::TlsExporter),
            // Native WSS endpoint per spec TRANSPORT_WS §2.
            path: Some("/shamir/v1".to_string()),
            kdf_override: None,
            browser_origin_allowlist: vec![],
            authority: None,
        }],
        tls: TlsConfig {
            cert_path: data_dir.join("cert.pem"),
            key_path: data_dir.join("key.pem"),
        },
        security: Default::default(),
        audit: Default::default(),
        observability: shamir_server::config::ObservabilityConfig {
            addr: String::new(),
            allow_public_metrics: false,
        },
        replication: None,
        backup: None,
    }
}

// --------------------------------------------------------------------------
// Test
// --------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn mvp_full_pipeline_ws_native_tls_scram_batch_query() {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();

    let temp = TempDir::new().expect("tempdir");
    let config = make_test_config(&temp);

    let password = b"correct horse battery staple".to_vec();
    let bootstrap = BootstrapMode::Password {
        username: "admin".into(),
        password: Zeroizing::new(password.clone()),
    };
    let launcher = ServerLauncher {
        config,
        bootstrap,
        node_mode: Default::default(),
    };
    let handle = launcher.launch().await.expect("launcher boot");
    let server_addr = handle
        .first_tls_exporter_addr()
        .expect("WS listener should be bound");

    // ----- Client: TLS+WS upgrade in one go -----
    let client_cfg =
        make_client_config_app_authenticated(AppLayerServerAuth::exporter_bound()).unwrap();
    let connector = Connector::Rustls(client_cfg);
    let url = format!("wss://localhost:{}/shamir/v1", server_addr.port());

    // tokio_tungstenite resolves "localhost" via DNS; we want to land on
    // the actual bound IP (which is 127.0.0.1 from `addr: 127.0.0.1:0`).
    // Pre-build a TcpStream and pass it via `client_async_tls_with_config`.
    let tcp = tokio::net::TcpStream::connect(server_addr)
        .await
        .expect("tcp");
    let mut req = url.into_client_request().expect("uri");
    req.headers_mut().insert(
        "Sec-WebSocket-Protocol",
        HeaderValue::from_static("shamir-v1"),
    );

    let (ws, _resp) = tokio_tungstenite::client_async_tls_with_config(
        req,
        tcp,
        None, // request config
        Some(connector),
    )
    .await
    .expect("ws+tls upgrade");

    // Extract the TLS exporter from the underlying client TLS stream —
    // identical channel-binding logic to the server-side
    // `accept_loop_ws_native`.
    let exporter = match ws.get_ref() {
        MaybeTlsStream::Rustls(tls) => {
            extract_tls_exporter(tls).expect("exporter must be extractable on TLS 1.3")
        }
        other => panic!("expected MaybeTlsStream::Rustls, got {:?}", other),
    };

    let mut ws = ws;

    // ----- SCRAM via WS frames -----
    let username = NormalizedUsername::from_raw("admin").expect("username");
    let hs = HandshakeBuilder::new(
        username.clone(),
        TransportKind::WebSocket,
        BindingMode::TlsExporter,
    )
    .tls_exporter(exporter)
    .accept_new_host(true)
    .build()
    .expect("handshake builder");

    // auth_init
    let init = hs.auth_init_version(ProtocolVersion(2));
    let init_wire = WireAuthInit {
        user: init.user,
        client_nonce: init.client_nonce.to_vec(),
        binding_mode: init.binding_mode,
        version: init.version,
    };
    ws_send(&mut ws, &rmp_serde::to_vec(&init_wire).unwrap())
        .await
        .expect("send auth_init");

    // challenge
    let mut buf = Vec::new();
    ws_recv_into(&mut ws, MAX_WS_FRAME_SIZE, &mut buf)
        .await
        .expect("read challenge");
    let challenge = crate::common::decode_signed_challenge(&buf, &hs);

    // proof
    let mut password_buf = password.clone();
    let (proof, derived, am) = hs
        .process_challenge_version(&challenge, &mut password_buf, ProtocolVersion(2))
        .expect("process challenge");
    let proof_wire = WireClientProof {
        client_proof: proof.to_vec(),
    };
    ws_send(&mut ws, &rmp_serde::to_vec(&proof_wire).unwrap())
        .await
        .expect("send proof");

    // auth_ok
    ws_recv_into(&mut ws, MAX_WS_FRAME_SIZE, &mut buf)
        .await
        .expect("read auth_ok");
    let ok_wire = decode_auth_ok(&buf).expect("decode auth_ok");
    let mut sig32 = [0u8; 32];
    sig32.copy_from_slice(&ok_wire.server_signature);
    let mut pub32 = [0u8; 32];
    pub32.copy_from_slice(&ok_wire.server_pub_key);
    let mut id_sig = [0u8; 64];
    id_sig.copy_from_slice(&ok_wire.identity_sig);
    let mut session_id = [0u8; 32];
    session_id.copy_from_slice(&ok_wire.session_id);

    let pinned = Arc::new(std::sync::Mutex::new(None::<[u8; 32]>));
    let pinned_for_capture = pinned.clone();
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
    let success = hs
        .process_auth_ok(&auth_ok, &derived, &am, |pin| {
            *pinned_for_capture.lock().unwrap() = Some(*pin);
        })
        .expect("process auth_ok");
    assert_eq!(success.session_id, session_id);
    assert!(pinned.lock().unwrap().is_some(), "TOFU pin captured");

    // activation exchange
    let activation = Activation::new(
        &derived.client_key,
        &am,
        session_id,
        Binding {
            transport: TransportKind::WebSocket,
            mode: BindingMode::TlsExporter,
            exporter,
        },
    );
    ws_recv_into(&mut ws, MAX_WS_FRAME_SIZE, &mut buf)
        .await
        .expect("read activation challenge");
    ws_send(&mut ws, &activation.confirm(&buf))
        .await
        .expect("send activation confirm");
    ws_recv_into(&mut ws, MAX_WS_FRAME_SIZE, &mut buf)
        .await
        .expect("read activation grant");
    let session = activation.grant(&buf);

    // ----- Batch A: create the table (admin op) -----
    // create_table and insert can NOT live in the same batch because the
    // planner runs independent ops in a single parallel stage and the
    // insert can race ahead of the create — same constraint as mvp_e2e.
    let mut mk_batch = shamir_query_builder::batch::Batch::new();
    mk_batch.id(1);
    mk_batch.create_table("tb", shamir_query_builder::ddl::create_table("ws_items"));
    let req_a = DbRequest::Execute {
        query_version: shamir_server::version::CURRENT_QUERY_LANG_VERSION,
        db: "default".into(),
        batch: mk_batch.build(),
    };
    let env_a = session.request_at(
        0,
        41,
        shamir_query_types::wire::codec::wire_encode(&req_a).unwrap(),
    );
    ws_send(&mut ws, &env_a).await.expect("send mk");
    ws_recv_into(&mut ws, MAX_WS_FRAME_SIZE, &mut buf)
        .await
        .expect("read mk");
    let resp = ResponseEnvelope::from_msgpack(&buf).expect("env mk");
    let db_resp: DbResponse =
        shamir_query_types::wire::codec::wire_decode(&resp.res).expect("decode mk");
    match &db_resp {
        DbResponse::Batch { .. } => {}
        other => panic!("create_table failed: {:?}", other),
    }

    // ----- Batch B: insert + read in one go (those two are safe because
    // the read sees the insert from the same stage when we have only one
    // table involved — but to be deterministic we issue them in two
    // separate batches as well). -----
    // A dictionary client against the same WS listener registers the
    // spellings and yields the repo scope for the builder and the row check.
    let dict_client = shamir_client::Client::connect_ws(shamir_client::ConnectOptions {
        addr: server_addr,
        server_name: "localhost".to_string(),
        username: "admin".to_string(),
        password: Zeroizing::new(password.clone()),
        accept_new_host: true,
        trusted_pin: None,
        connect_timeout: None,
        handshake_timeout: None,
        request_timeout: None,
    })
    .await
    .expect("dictionary client connect over WS");
    let dict = crate::common::repo_field_dict(&dict_client, "default", "main", &["id", "n"]).await;
    let mut ins_batch = shamir_query_builder::batch::Batch::new();
    ins_batch.id(2);
    ins_batch
        .try_upsert(
            "ins",
            shamir_query_builder::write::upsert("ws_items")
                .scoped(dict.clone())
                .key(shamir_query_builder::doc! { "id" => "a" })
                .value(shamir_query_builder::doc! { "id" => "a", "n" => 7 }),
        )
        .unwrap();
    let ins = ins_batch.build();
    let req_b = DbRequest::Execute {
        query_version: shamir_server::version::CURRENT_QUERY_LANG_VERSION,
        db: "default".into(),
        batch: ins,
    };
    let env_b = session.request_at(
        1,
        42,
        shamir_query_types::wire::codec::wire_encode(&req_b).unwrap(),
    );
    ws_send(&mut ws, &env_b).await.expect("send ins");
    ws_recv_into(&mut ws, MAX_WS_FRAME_SIZE, &mut buf)
        .await
        .expect("read ins");
    let resp = ResponseEnvelope::from_msgpack(&buf).expect("env ins");
    let db_resp: DbResponse =
        shamir_query_types::wire::codec::wire_decode(&resp.res).expect("decode ins");
    match &db_resp {
        DbResponse::Batch { .. } => {}
        other => panic!("insert failed: {:?}", other),
    }

    let mut rd_batch = shamir_query_builder::batch::Batch::new();
    rd_batch.id(3);
    rd_batch
        .try_query(
            "rd",
            shamir_query_builder::Query::from("ws_items").with_scope(dict.clone()),
        )
        .expect("query build");
    let rd = rd_batch.build();
    let req_c = DbRequest::Execute {
        query_version: shamir_server::version::CURRENT_QUERY_LANG_VERSION,
        db: "default".into(),
        batch: rd,
    };
    let env_c = session.request_at(
        2,
        43,
        shamir_query_types::wire::codec::wire_encode(&req_c).unwrap(),
    );
    ws_send(&mut ws, &env_c).await.expect("send rd");
    ws_recv_into(&mut ws, MAX_WS_FRAME_SIZE, &mut buf)
        .await
        .expect("read rd");
    let resp = ResponseEnvelope::from_msgpack(&buf).expect("env rd");
    assert_eq!(resp.request_id, Some(43), "request_id echoed");

    let db_resp: DbResponse =
        shamir_query_types::wire::codec::wire_decode(&resp.res).expect("decode rd");
    match db_resp {
        DbResponse::Batch { response } => {
            let rd = response.results.get(&OpSlot(0)).expect("rd alias");
            assert_eq!(rd.records.len(), 1, "exactly one record");
            assert_eq!(
                crate::common::record_str(&rd.records[0], dict.as_ref(), "id"),
                Some("a")
            );
            assert_eq!(
                crate::common::record_i64(&rd.records[0], dict.as_ref(), "n"),
                Some(7)
            );
        }
        other => panic!("expected Batch, got {:?}", other),
    }
    dict_client.close().await;

    // Graceful close.
    let _ = ws.close(None).await;
    // Drain server's close frame (best effort; timeout to avoid hang).
    let _ = tokio::time::timeout(
        Duration::from_millis(200),
        ws_recv_into(&mut ws, MAX_WS_FRAME_SIZE, &mut buf),
    )
    .await;
    handle.shutdown().await;
}
