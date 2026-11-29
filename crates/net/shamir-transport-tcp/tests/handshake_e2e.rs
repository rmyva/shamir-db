//! End-to-end test: TCP + TLS 1.3 + length-prefix framing + SCRAM-Argon2id.
//!
//! Validates that:
//!   1. TLS 1.3 succeeds with self-signed cert + custom verifier (Ed25519 pin
//!      done at protocol layer).
//!   2. TLS exporter is identical on both ends.
//!   3. SCRAM proof verifies and `auth_ok` is bit-exactly accepted by the
//!      client (mutual auth, pin check, identity Ed25519 verify).
//!
//! This transport harness explicitly exercises the legacy v1 handshake.

use std::sync::Arc;

use rustls::crypto::aws_lc_rs::{default_provider, sign::any_supported_type};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};
use rustls::server::ResolvesServerCert;
use rustls::sign::CertifiedKey;
use shamir_connect::client::handshake::{HandshakeBuilder, ServerAuthOk, ServerChallenge};
use shamir_connect::common::crypto::{sha256, Ed25519Keypair};
use shamir_connect::common::kdf_params::KdfParams;
use shamir_connect::common::types::{BindingMode, TransportKind};
use shamir_connect::common::username::NormalizedUsername;
use shamir_connect::server::config::{ListenerPolicy, ServerSecrets};
use shamir_connect::server::handshake::SESSION_MAX_AGE_NS;
use shamir_connect::server::handshake::{
    AuthInitView, IdentitySnapshot, ProofOutcome, ServerHandshake,
};
use shamir_connect::server::user_record::UserRecord;

use shamir_transport_tcp::framing::{read_frame, write_frame, MAX_FRAME_SIZE_DEFAULT};
use shamir_transport_tcp::tls::{
    extract_tls_exporter, generate_self_signed_server_cert, make_client_config_app_authenticated,
    make_server_config_from_pem, AppLayerServerAuth,
};

#[path = "fixtures/handshake.rs"]
mod handshake_fixture;
use handshake_fixture::{
    fast_kdf, make_user, WireAuthInit, WireAuthOk, WireChallenge, WireClientProof,
};
use tokio::io::{split, AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::{TlsAcceptor, TlsConnector};

// ----------------------------------------------------------------------------
// Wire frames (test-local subset of the spec — protocol layer is transport-
// agnostic so this transport binding chooses its own envelope encoding).
// ----------------------------------------------------------------------------

// ----------------------------------------------------------------------------
// Test
// ----------------------------------------------------------------------------

#[tokio::test]
async fn full_handshake_over_tcp_tls() {
    // Install rustls crypto provider once.
    let _ = default_provider().install_default();

    // ---- Test fixture: identity, user record, password ----
    let identity = Arc::new(Ed25519Keypair::generate());
    let secrets = Arc::new(ServerSecrets {
        server_secret: [0xaa; 32],
        lockout_secret: [0xbb; 32],
    });
    let listener_policy = ListenerPolicy::new(BindingMode::TlsExporter);
    let password: &[u8] = b"correct horse battery staple";
    let (user_record, username) = make_user(password);
    let server_pub = identity.public_bytes();
    let pinned_hash = sha256(&server_pub);

    // ---- TLS configs ----
    let (cert_pem, key_pem) = generate_self_signed_server_cert(vec!["localhost".into()]).unwrap();
    let server_cfg = make_server_config_from_pem(&cert_pem, &key_pem).unwrap();
    let client_cfg =
        make_client_config_app_authenticated(AppLayerServerAuth::exporter_bound()).unwrap();

    // ---- Listener ----
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let acceptor = TlsAcceptor::from(server_cfg);

    let server_identity = identity.clone();
    let server_secrets = secrets.clone();
    let server_user = user_record.clone();
    let server_username = username.clone();
    let server_task = tokio::spawn(async move {
        let (tcp, _) = listener.accept().await.unwrap();
        let tls = acceptor.accept(tcp).await.unwrap();
        let exporter = extract_tls_exporter(&tls).expect("exporter");

        let (mut r, mut w) = split(tls);

        // 1) Receive auth_init
        let init_bytes = read_frame(&mut r, MAX_FRAME_SIZE_DEFAULT).await.unwrap();
        let init: WireAuthInit = rmp_serde::from_slice(&init_bytes).unwrap();
        assert_eq!(init.version, 1, "transport harness client is v1");
        let mut client_nonce = [0u8; 32];
        client_nonce.copy_from_slice(&init.client_nonce);
        let init_view = AuthInitView {
            user: NormalizedUsername::from_raw(&init.user).unwrap(),
            client_nonce,
            binding_mode: BindingMode::from_u8(init.binding_mode).unwrap(),
            version: init.version,
        };

        // 2) Build server handshake state
        let kdf_default = fast_kdf();
        let lookup = |u: &NormalizedUsername| -> Option<UserRecord> {
            if u.as_str() == server_username.as_str() {
                Some(server_user.clone())
            } else {
                None
            }
        };
        let hs = ServerHandshake::new(
            listener_policy,
            TransportKind::Tcp,
            &server_secrets,
            init_view,
            exporter,
            kdf_default,
            lookup,
        )
        .unwrap();

        // 3) Send challenge
        let ch = hs.challenge();
        let wire_ch = WireChallenge {
            salt: ch.salt.to_vec(),
            memory_kb: ch.kdf_params.memory_kb,
            time: ch.kdf_params.time,
            parallelism: ch.kdf_params.parallelism,
            argon2_version: ch.kdf_params.argon2_version,
            server_nonce: ch.server_nonce.to_vec(),
        };
        let bytes = rmp_serde::to_vec(&wire_ch).unwrap();
        write_frame(&mut w, &bytes).await.unwrap();

        // 4) Receive client_proof
        let proof_bytes = read_frame(&mut r, MAX_FRAME_SIZE_DEFAULT).await.unwrap();
        let proof_msg: WireClientProof = rmp_serde::from_slice(&proof_bytes).unwrap();
        let mut proof_arr = [0u8; 32];
        proof_arr.copy_from_slice(&proof_msg.client_proof);

        // 5) Verify and respond auth_ok / fail
        match hs
            .verify_proof(
                &proof_arr,
                &IdentitySnapshot::single((*server_identity).clone()),
                SESSION_MAX_AGE_NS,
            )
            .unwrap()
        {
            ProofOutcome::Accepted(ok) => {
                let wire = WireAuthOk {
                    server_signature: ok.server_signature.to_vec(),
                    server_pub_key: ok.server_pub_key.to_vec(),
                    identity_sig: ok.identity_sig.to_vec(),
                    session_id: ok.session_id.to_vec(),
                    expires_at_ns: ok.expires_at_ns,
                };
                let bytes = rmp_serde::to_vec(&wire).unwrap();
                write_frame(&mut w, &bytes).await.unwrap();
            }
            ProofOutcome::Rejected => panic!("server rejected proof unexpectedly"),
        }
        // Drain a short read so client side gets EOF graciously.
        let _ = w.shutdown().await;
        let mut tmp = [0u8; 1];
        let _ = r.read(&mut tmp).await;
    });

    // ---- Client side ----
    let connector = TlsConnector::from(client_cfg);
    let server_name = rustls::pki_types::ServerName::try_from("localhost").unwrap();
    let tcp = TcpStream::connect(addr).await.unwrap();
    let tls = connector.connect(server_name, tcp).await.unwrap();
    let exporter = extract_tls_exporter(&tls).expect("client exporter");

    let (mut r, mut w) = split(tls);

    let mut hs = HandshakeBuilder::new(
        username.clone(),
        TransportKind::Tcp,
        BindingMode::TlsExporter,
    )
    .tls_exporter(exporter)
    .pinned_hash(pinned_hash)
    .build()
    .unwrap();
    // suppress unused-mut: hs is read-only beyond build; keep `let mut` cosmetic-free
    let _ = &mut hs;

    // Send auth_init
    let init = hs.auth_init();
    let init_wire = WireAuthInit {
        user: init.user,
        client_nonce: init.client_nonce.to_vec(),
        binding_mode: init.binding_mode,
        version: init.version,
    };
    let bytes = rmp_serde::to_vec(&init_wire).unwrap();
    write_frame(&mut w, &bytes).await.unwrap();

    // Read challenge
    let ch_bytes = read_frame(&mut r, MAX_FRAME_SIZE_DEFAULT).await.unwrap();
    let ch_wire: WireChallenge = rmp_serde::from_slice(&ch_bytes).unwrap();
    let mut salt = [0u8; 16];
    salt.copy_from_slice(&ch_wire.salt);
    let mut server_nonce = [0u8; 32];
    server_nonce.copy_from_slice(&ch_wire.server_nonce);
    let challenge = ServerChallenge {
        salt,
        kdf_params: KdfParams {
            memory_kb: ch_wire.memory_kb,
            time: ch_wire.time,
            parallelism: ch_wire.parallelism,
            argon2_version: ch_wire.argon2_version,
        },
        server_nonce,
    };

    // Compute proof
    let mut password_buf = password.to_vec();
    let (hs, proof, derived, am) = tokio::task::spawn_blocking(move || {
        let (proof, derived, am) = hs.process_challenge(&challenge, &mut password_buf).unwrap();
        (hs, proof, derived, am)
    })
    .await
    .unwrap();

    // Send proof
    let proof_wire = WireClientProof {
        client_proof: proof.to_vec(),
    };
    let bytes = rmp_serde::to_vec(&proof_wire).unwrap();
    write_frame(&mut w, &bytes).await.unwrap();

    // Read auth_ok
    let ok_bytes = read_frame(&mut r, MAX_FRAME_SIZE_DEFAULT).await.unwrap();
    let ok_wire: WireAuthOk = rmp_serde::from_slice(&ok_bytes).unwrap();
    let mut sig32 = [0u8; 32];
    sig32.copy_from_slice(&ok_wire.server_signature);
    let mut pub32 = [0u8; 32];
    pub32.copy_from_slice(&ok_wire.server_pub_key);
    let mut id_sig = [0u8; 64];
    id_sig.copy_from_slice(&ok_wire.identity_sig);
    let mut sid = [0u8; 32];
    sid.copy_from_slice(&ok_wire.session_id);
    let auth_ok = ServerAuthOk {
        server_signature: sig32,
        server_pub_key: pub32,
        identity_sig: id_sig,
        session_id: sid,
        expires_at_ns: ok_wire.expires_at_ns,
        resumption_ticket: None,
        resumption_expires_at_ns: None,
        rotation_in_progress: None,
        kdf_upgrade_required: None,
    };

    // Verify (mutual auth + pin + identity)
    let success = hs
        .process_auth_ok(&auth_ok, &derived, &am, |_pin| {
            panic!("pin already known — TOFU should not fire");
        })
        .unwrap();

    assert_eq!(success.session_id, auth_ok.session_id);
    assert_eq!(success.expires_at_ns, auth_ok.expires_at_ns);
    assert_eq!(auth_ok.server_pub_key, server_pub);

    // Cleanly close.
    let _ = w.shutdown().await;
    server_task.await.unwrap();
}

#[tokio::test]
async fn rv_transport_tcp_1257db79_matched_certificate_key_control_completes_tls() {
    let _ = default_provider().install_default();
    let (cert_pem, key_pem) = generate_self_signed_server_cert(vec!["localhost".into()]).unwrap();
    let server_cfg = make_server_config_from_pem(&cert_pem, &key_pem).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let acceptor = TlsAcceptor::from(server_cfg);
    let task = tokio::spawn(async move {
        let (tcp, _) = listener.accept().await.unwrap();
        acceptor.accept(tcp).await
    });
    let cfg = make_client_config_app_authenticated(AppLayerServerAuth::exporter_bound()).unwrap();
    let tls = TlsConnector::from(cfg)
        .connect(
            rustls::pki_types::ServerName::try_from("localhost").unwrap(),
            TcpStream::connect(addr).await.unwrap(),
        )
        .await
        .expect("matching certificate/signing key connects");
    assert!(extract_tls_exporter(&tls).is_ok());
    drop(tls);
    assert!(task.await.unwrap().is_ok());
}

#[tokio::test]
async fn rv_transport_tcp_1257db79_certificate_verify_rejects_mismatched_resolver_key() {
    #[derive(Debug)]
    struct FixedResolver(Arc<CertifiedKey>);
    impl ResolvesServerCert for FixedResolver {
        fn resolve(&self, _hello: rustls::server::ClientHello<'_>) -> Option<Arc<CertifiedKey>> {
            Some(self.0.clone())
        }
    }
    let _ = default_provider().install_default();
    let (cert_pem, _) = generate_self_signed_server_cert(vec!["localhost".into()]).unwrap();
    let other_key = rcgen::KeyPair::generate().unwrap();
    let certs = rustls::pki_types::CertificateDer::pem_slice_iter(cert_pem.as_bytes())
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    let der = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(other_key.serialize_der()));
    let signing = any_supported_type(&der).unwrap();
    let resolver = Arc::new(FixedResolver(Arc::new(CertifiedKey::new(certs, signing))));
    let provider = Arc::new(default_provider());
    let server = rustls::ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .unwrap()
        .with_no_client_auth()
        .with_cert_resolver(resolver);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let acceptor = TlsAcceptor::from(Arc::new(server));
    let task = tokio::spawn(async move {
        let (tcp, _) = listener.accept().await.unwrap();
        acceptor.accept(tcp).await
    });
    let cfg = make_client_config_app_authenticated(AppLayerServerAuth::exporter_bound()).unwrap();
    let result = TlsConnector::from(cfg)
        .connect(
            rustls::pki_types::ServerName::try_from("localhost").unwrap(),
            TcpStream::connect(addr).await.unwrap(),
        )
        .await;
    assert!(
        result.is_err(),
        "client must reject CertificateVerify signature from unrelated key"
    );
    assert!(task.await.unwrap().is_err());
}

#[tokio::test]
async fn rv_transport_tcp_1257db79_proxy_leg_exporter_binding_is_rejected() {
    let _ = default_provider().install_default();
    let (server_cert, server_key) =
        generate_self_signed_server_cert(vec!["localhost".into()]).unwrap();
    let origin = TlsAcceptor::from(make_server_config_from_pem(&server_cert, &server_key).unwrap());
    let (proxy_cert, proxy_key) =
        generate_self_signed_server_cert(vec!["localhost".into()]).unwrap();
    let proxy = TlsAcceptor::from(make_server_config_from_pem(&proxy_cert, &proxy_key).unwrap());
    let origin_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin_addr = origin_listener.local_addr().unwrap();
    let origin_task = tokio::spawn(async move {
        let (tcp, _) = origin_listener.accept().await.unwrap();
        origin.accept(tcp).await.unwrap()
    });
    let proxy_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy_addr = proxy_listener.local_addr().unwrap();
    let proxy_task =
        tokio::spawn(async move {
            let (tcp, _) = proxy_listener.accept().await.unwrap();
            let inbound = proxy.accept(tcp).await.unwrap();
            let client = TlsConnector::from(
                make_client_config_app_authenticated(AppLayerServerAuth::exporter_bound()).unwrap(),
            );
            let outbound = client
                .connect(
                    rustls::pki_types::ServerName::try_from("localhost").unwrap(),
                    TcpStream::connect(origin_addr).await.unwrap(),
                )
                .await
                .unwrap();
            let inbound_exporter = extract_tls_exporter(&inbound).unwrap();
            let outbound_exporter = extract_tls_exporter(&outbound).unwrap();
            let (mut proxy_reader, mut proxy_writer) = tokio::io::split(inbound);
            let (mut target_reader, mut target_writer) = tokio::io::split(outbound);
            let first = tokio::spawn(async move {
                tokio::io::copy(&mut proxy_reader, &mut target_writer).await
            });
            let second = tokio::spawn(async move {
                tokio::io::copy(&mut target_reader, &mut proxy_writer).await
            });
            (inbound_exporter, outbound_exporter, first, second)
        });
    let connector = TlsConnector::from(
        make_client_config_app_authenticated(AppLayerServerAuth::exporter_bound()).unwrap(),
    );
    let tls = connector
        .connect(
            rustls::pki_types::ServerName::try_from("localhost").unwrap(),
            TcpStream::connect(proxy_addr).await.unwrap(),
        )
        .await
        .unwrap();
    let client_exporter = extract_tls_exporter(&tls).unwrap();
    let (proxy_inbound_exporter, proxy_outbound_exporter, _first, _second) =
        proxy_task.await.unwrap();
    assert_ne!(
        client_exporter, proxy_outbound_exporter,
        "distinct TLS legs have distinct exporters"
    );
    assert_ne!(proxy_inbound_exporter, proxy_outbound_exporter);
    let proof =
        shamir_connect::common::identity::resume_proof_message(&[0x11; 32], &client_exporter);
    assert_ne!(
        proof,
        shamir_connect::common::identity::resume_proof_message(
            &[0x11; 32],
            &proxy_outbound_exporter
        )
    );
    drop(tls);
    drop(origin_task);
}
