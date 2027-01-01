//! Shared fixtures, wire-frame mirrors, SCRAM login helper and request
//! builders for the `permission_e2e` integration tests.
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tempfile::TempDir;
use tokio::io::{split, AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;

use crate::common::decode_signed_challenge;

use shamir_connect::client::handshake::{HandshakeBuilder, ServerAuthOk};
use shamir_connect::common::envelope::ResponseEnvelope;
use shamir_connect::common::types::{BindingMode, ProtocolVersion, TransportKind};
use shamir_connect::common::username::NormalizedUsername;
use shamir_query_types::admin::DictionaryReceipt;
use shamir_query_types::read::receipts::TypedReplyDto;
use shamir_query_types::read::{OpSlot, QueryRecord, ScopeTable};

use shamir_scram_test_support::{decode_auth_ok, Activation, Binding, HeldSession};

use shamir_transport_tcp::framing::{read_frame, write_frame, MAX_FRAME_SIZE_DEFAULT};
use shamir_transport_tcp::tls::{
    extract_tls_exporter, make_client_config_app_authenticated, AppLayerServerAuth,
};

use shamir_server::config::{
    Config, KdfConfig, ListenerConfig, ListenerKind, LoggingConfig, ProfileKind, SecurityConfig,
    TlsConfig,
};
use shamir_server::db_handler::{DbRequest, DbResponse};
use shamir_server::version::CURRENT_QUERY_LANG_VERSION;
use shamir_test_diag::FlakeGuard;

// --------------------------------------------------------------------------
// Wire-frame mirrors (same as mvp_e2e.rs)
// --------------------------------------------------------------------------

#[derive(Serialize, Deserialize)]
pub(crate) struct WireAuthInit {
    user: String,
    #[serde(with = "serde_bytes")]
    client_nonce: Vec<u8>,
    binding_mode: u8,
    version: u8,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct WireClientProof {
    #[serde(with = "serde_bytes")]
    client_proof: Vec<u8>,
}

fn directory_count(path: &Path) -> String {
    match std::fs::read_dir(path) {
        Ok(entries) => entries
            .filter_map(Result::ok)
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
            .count()
            .to_string(),
        Err(error) => format!("unavailable: {error}"),
    }
}

pub(crate) fn fast_kdf() -> KdfConfig {
    KdfConfig {
        memory_kb: 19_456,
        time: 2,
        parallelism: 1,
        argon2_version: 0x13,
    }
}

pub(crate) fn make_test_config(temp: &TempDir) -> Config {
    let data_dir: PathBuf = temp.path().to_path_buf();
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
            kind: ListenerKind::Tcp,
            addr: "127.0.0.1:0".to_string(),
            profile: Some(ProfileKind::TlsExporter),
            path: None,
            kdf_override: None,
            browser_origin_allowlist: vec![],
            authority: None,
        }],
        tls: TlsConfig {
            cert_path: data_dir.join("cert.pem"),
            key_path: data_dir.join("key.pem"),
        },
        security: SecurityConfig {
            auth_init_rate_per_second: 1000,
            ..Default::default()
        },
        audit: Default::default(),
        observability: shamir_server::config::ObservabilityConfig {
            addr: String::new(),
            allow_public_metrics: false,
        },
        replication: None,
        backup_allowed_roots: None,
        backup: None,
    }
}

pub(crate) async fn roundtrip<R, W>(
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
    tokio::time::timeout(
        crate::common::timeouts::SERVER_RESPONSE_TIMEOUT,
        roundtrip_inner(req, sid, next_rid, w, r),
    )
    .await
    .expect("response within 120s")
}

pub(crate) async fn roundtrip_with_read_diagnostics<R, W>(
    req: &DbRequest,
    sid: HeldSession,
    next_rid: &mut u32,
    w: &mut W,
    r: &mut R,
    guard: &FlakeGuard,
    data_dir: PathBuf,
) -> DbResponse
where
    R: tokio::io::AsyncRead + Unpin,
    W: tokio::io::AsyncWrite + Unpin,
{
    let keyspaces = data_dir.join("gtest").join("main").join("keyspaces");
    guard.note(
        "keyspace subdirectory count before Bob read",
        directory_count(&keyspaces),
    );
    match tokio::time::timeout(
        crate::common::timeouts::SERVER_RESPONSE_TIMEOUT,
        roundtrip_inner(req, sid, next_rid, w, r),
    )
    .await
    {
        Ok(resp) => resp,
        Err(_) => {
            guard.mark("Bob read response timed out");
            guard.note(
                "keyspace subdirectory count at Bob read timeout",
                directory_count(&keyspaces),
            );
            guard.note(
                "runtime global queue depth at Bob read timeout",
                tokio::runtime::Handle::current()
                    .metrics()
                    .global_queue_depth()
                    .to_string(),
            );
            panic!("Bob's read response within 120s");
        }
    }
}

async fn roundtrip_inner<R, W>(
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
    tracing::debug!(request_id = rid, "permission e2e request written");
    let resp_bytes = read_frame(r, MAX_FRAME_SIZE_DEFAULT)
        .await
        .expect("read response");
    let resp_envelope = ResponseEnvelope::from_msgpack(&resp_bytes).expect("response envelope");
    tracing::debug!(
        request_id = ?resp_envelope.request_id,
        expected_request_id = rid,
        "permission e2e reply read"
    );
    assert_eq!(resp_envelope.request_id, Some(rid), "request_id echoed");
    shamir_query_types::wire::codec::wire_decode::<DbResponse>(&resp_envelope.res)
        .expect("decode DbResponse")
}

/// SCRAM-authenticate, activate and return (session, read_half, write_half, next_rid).
pub(crate) async fn scram_login(
    server_addr: std::net::SocketAddr,
    username: &str,
    password: &[u8],
) -> (
    HeldSession,
    tokio::io::ReadHalf<tokio_rustls::client::TlsStream<TcpStream>>,
    tokio::io::WriteHalf<tokio_rustls::client::TlsStream<TcpStream>>,
    u32,
) {
    let norm_username = NormalizedUsername::from_raw(username).expect("username");

    let client_cfg =
        make_client_config_app_authenticated(AppLayerServerAuth::exporter_bound()).unwrap();
    let connector = TlsConnector::from(client_cfg);
    let server_name = rustls::pki_types::ServerName::try_from("localhost").unwrap();
    let tcp = match TcpStream::connect(server_addr).await {
        Ok(t) => t,
        Err(e) => panic!("TCP connect to {} failed: {}", server_addr, e),
    };
    let tls = match connector.connect(server_name, tcp).await {
        Ok(t) => t,
        Err(e) => panic!("TLS handshake to {} failed: {}", server_addr, e),
    };
    let exporter = extract_tls_exporter(&tls).expect("client exporter");

    let hs = HandshakeBuilder::new(norm_username, TransportKind::Tcp, BindingMode::TlsExporter)
        .tls_exporter(exporter)
        .accept_new_host(true)
        .build()
        .expect("handshake builder");

    let (mut r, mut w) = split(tls);

    // auth_init
    let init = hs.auth_init_version(ProtocolVersion(2));
    assert_eq!(init.version, ProtocolVersion(2).as_u8());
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
    let challenge = decode_signed_challenge(&ch_bytes, &hs);

    // derive proof
    let mut password_buf = password.to_vec();
    let (proof, derived, am) = hs
        .process_challenge_version(&challenge, &mut password_buf, ProtocolVersion(2))
        .expect("process challenge");

    // send proof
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

/// Build a simple `BatchRequest` that reads from a table.
pub(crate) fn read_batch(table: &str) -> shamir_db::query::batch::BatchRequest {
    let mut b = shamir_query_builder::batch::Batch::new();
    b.try_query("rd", shamir_query_builder::Query::from(table))
        .expect("query registers");
    b.build()
}

/// Build a batch with a single chmod op on a table. `session_id` is the
/// signing session's bearer token — chmod is HMAC-gated (task #542).
pub(crate) fn chmod_batch(
    session_id: HeldSession,
    db: &str,
    store: &str,
    table: &str,
    mode: u16,
) -> DbRequest {
    let resource = shamir_query_builder::ddl::res::table(db, store, table);
    let key = shamir_query_types::hmac::derive_session_hmac_key(&session_id);
    let op = shamir_query_types::batch::BatchOp::Chmod(shamir_query_types::admin::ChmodOp {
        chmod: resource.clone(),
        mode,
        hmac: None,
    });
    let tag = shamir_query_types::hmac::compute_tag_hex(
        &key,
        &shamir_query_types::hmac::canonical_batch_op(db, &op).expect("chmod canonical form"),
    );
    let mut b = shamir_query_builder::batch::Batch::new();
    b.chmod(
        "cm",
        shamir_query_builder::ddl::chmod(resource, mode)
            .hmac(tag)
            .build()
            .expect("build chmod"),
    );
    DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: db.into(),
        batch: b.build(),
    }
}

/// Build a batch with a single chmod op on a database (top-level container).
/// `session_id` is the signing session's bearer token.
pub(crate) fn chmod_db_batch(session_id: HeldSession, db: &str, mode: u16) -> DbRequest {
    let resource = shamir_query_builder::ddl::res::database(db);
    let key = shamir_query_types::hmac::derive_session_hmac_key(&session_id);
    let op = shamir_query_types::batch::BatchOp::Chmod(shamir_query_types::admin::ChmodOp {
        chmod: resource.clone(),
        mode,
        hmac: None,
    });
    let tag = shamir_query_types::hmac::compute_tag_hex(
        &key,
        &shamir_query_types::hmac::canonical_batch_op(db, &op).expect("chmod canonical form"),
    );
    let mut b = shamir_query_builder::batch::Batch::new();
    b.chmod(
        "cm",
        shamir_query_builder::ddl::chmod(resource, mode)
            .hmac(tag)
            .build()
            .expect("build chmod"),
    );
    DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: db.into(),
        batch: b.build(),
    }
}

/// Build a batch with a single chmod op on a store/repo. `session_id` is
/// the signing session's bearer token.
pub(crate) fn chmod_store_batch(
    session_id: HeldSession,
    db: &str,
    store: &str,
    mode: u16,
) -> DbRequest {
    let resource = shamir_query_builder::ddl::res::store(db, store);
    let key = shamir_query_types::hmac::derive_session_hmac_key(&session_id);
    let op = shamir_query_types::batch::BatchOp::Chmod(shamir_query_types::admin::ChmodOp {
        chmod: resource.clone(),
        mode,
        hmac: None,
    });
    let tag = shamir_query_types::hmac::compute_tag_hex(
        &key,
        &shamir_query_types::hmac::canonical_batch_op(db, &op).expect("chmod canonical form"),
    );
    let mut b = shamir_query_builder::batch::Batch::new();
    b.chmod(
        "cm",
        shamir_query_builder::ddl::chmod(resource, mode)
            .hmac(tag)
            .build()
            .expect("build chmod"),
    );
    DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: db.into(),
        batch: b.build(),
    }
}

/// Build a batch with a single chgrp op on a table. `session_id` is the
/// signing session's bearer token — chgrp is HMAC-gated (task #542).
pub(crate) fn chgrp_batch(
    session_id: HeldSession,
    db: &str,
    store: &str,
    table: &str,
    group: u64,
) -> DbRequest {
    let resource = shamir_query_builder::ddl::res::table(db, store, table);
    let key = shamir_query_types::hmac::derive_session_hmac_key(&session_id);
    let op = shamir_query_types::batch::BatchOp::Chgrp(shamir_query_types::admin::ChgrpOp {
        chgrp: resource.clone(),
        group: Some(group),
        hmac: None,
    });
    let tag = shamir_query_types::hmac::compute_tag_hex(
        &key,
        &shamir_query_types::hmac::canonical_batch_op(db, &op).expect("chgrp canonical form"),
    );
    let mut b = shamir_query_builder::batch::Batch::new();
    b.chgrp(
        "cg",
        shamir_query_builder::ddl::chgrp(resource, Some(group))
            .hmac(tag)
            .build()
            .expect("build chgrp"),
    );
    DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: db.into(),
        batch: b.build(),
    }
}

/// Build a batch creating a group. `session_id` is the signing session's
/// bearer token — create_group is HMAC-gated (task #551).
pub(crate) fn create_group_req(session_id: HeldSession, db: &str, name: &str) -> DbRequest {
    let key = shamir_query_types::hmac::derive_session_hmac_key(&session_id);
    let op =
        shamir_query_types::batch::BatchOp::CreateGroup(shamir_query_types::admin::CreateGroupOp {
            create_group: name.into(),
            hmac: None,
        });
    let tag = shamir_query_types::hmac::compute_tag_hex(
        &key,
        &shamir_query_types::hmac::canonical_batch_op(db, &op)
            .expect("create-group canonical form"),
    );
    let mut b = shamir_query_builder::batch::Batch::new();
    b.create_group(
        "mk",
        shamir_query_builder::ddl::create_group(name)
            .hmac(tag)
            .build()
            .expect("build create group"),
    );
    DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: db.into(),
        batch: b.build(),
    }
}

/// Build a batch adding a user to a group. `session_id` is the signing
/// session's bearer token — add_group_member is HMAC-gated (task #551).
pub(crate) fn add_group_member_req(
    session_id: HeldSession,
    db: &str,
    group_name: &str,
    user_id: u64,
) -> DbRequest {
    let group = shamir_query_builder::ddl::GroupRef::Name {
        name: group_name.to_string(),
    };
    let key = shamir_query_types::hmac::derive_session_hmac_key(&session_id);
    let op = shamir_query_types::batch::BatchOp::AddGroupMember(
        shamir_query_types::admin::AddGroupMemberOp {
            add_group_member: group.clone(),
            user: user_id,
            hmac: None,
        },
    );
    let tag = shamir_query_types::hmac::compute_tag_hex(
        &key,
        &shamir_query_types::hmac::canonical_batch_op(db, &op)
            .expect("add-group-member canonical form"),
    );
    let mut b = shamir_query_builder::batch::Batch::new();
    b.add_group_member(
        "am",
        shamir_query_builder::ddl::add_group_member(group, user_id)
            .hmac(tag)
            .build()
            .expect("build add group member"),
    );
    DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: db.into(),
        batch: b.build(),
    }
}

/// Build a create_db request.
pub(crate) fn create_db_req(db_name: &str) -> DbRequest {
    let mut b = shamir_query_builder::batch::Batch::new();
    b.create_db("mk", shamir_query_builder::ddl::create_db(db_name));
    DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: "default".into(),
        batch: b.build(),
    }
}

/// Build a create_repo + create_table request.
pub(crate) fn create_repo_table_req(db_name: &str, table_name: &str) -> DbRequest {
    let mut b = shamir_query_builder::batch::Batch::new();
    b.create_repo("mr", shamir_query_builder::ddl::create_repo("main"));
    b.create_table("tb", shamir_query_builder::ddl::create_table(table_name));
    DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: db_name.into(),
        batch: b.build(),
    }
}

/// Build a create_table-only request (assumes `main` repo already exists).
pub(crate) fn create_table_only_req(db_name: &str, table_name: &str) -> DbRequest {
    let mut b = shamir_query_builder::batch::Batch::new();
    b.create_table("tb2", shamir_query_builder::ddl::create_table(table_name));
    DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: db_name.into(),
        batch: b.build(),
    }
}

/// Build a read request against a table.
pub(crate) fn read_req(db_name: &str, table_name: &str) -> DbRequest {
    DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: db_name.into(),
        batch: read_batch(table_name),
    }
}

/// Build a single-`DescribeTable`-op `DbRequest::Execute` (task #553
/// coarse-gate allowlist tests).
pub(crate) fn describe_table_req(db_name: &str, table: &str) -> DbRequest {
    let mut b = shamir_query_builder::batch::Batch::new();
    b.describe_table("dt", shamir_query_builder::ddl::describe_table(table));
    DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: db_name.into(),
        batch: b.build(),
    }
}

/// Build a single-`GetTableSchema`-op `DbRequest::Execute`.
pub(crate) fn get_table_schema_req(db_name: &str, table: &str) -> DbRequest {
    let mut b = shamir_query_builder::batch::Batch::new();
    b.get_table_schema("gs", shamir_query_builder::ddl::get_table_schema(table));
    DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: db_name.into(),
        batch: b.build(),
    }
}

/// Build a single-`AccessTree`-op `DbRequest::Execute`.
pub(crate) fn access_tree_req(db_name: &str) -> DbRequest {
    let mut b = shamir_query_builder::batch::Batch::new();
    b.access_tree("at", shamir_query_builder::ddl::access_tree());
    DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: db_name.into(),
        batch: b.build(),
    }
}

/// Build a single-`List(Databases)`-op `DbRequest::Execute`.
pub(crate) fn list_databases_req(db_name: &str) -> DbRequest {
    let mut b = shamir_query_builder::batch::Batch::new();
    b.list_databases("ld", shamir_query_builder::ddl::list_databases());
    DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: db_name.into(),
        batch: b.build(),
    }
}

/// Build a single-`List(Users)`-op `DbRequest::Execute`.
pub(crate) fn list_users_req(db_name: &str) -> DbRequest {
    let mut b = shamir_query_builder::batch::Batch::new();
    b.list_users("lu", shamir_query_builder::ddl::list_users());
    DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: db_name.into(),
        batch: b.build(),
    }
}

/// Build a request with a single nested `Batch{ inner: Read(table) }` —
/// the direct regression test for the rejected `is_write()`-based
/// relaxation (task #553): `Batch` must stay OUT of the coarse-gate
/// allowlist, so a forbidden-table `Read` nested inside a sub-batch must
/// still be denied outright by the coarse gate itself.
pub(crate) fn nested_batch_read_req(db_name: &str, table: &str) -> DbRequest {
    let mut outer = shamir_query_builder::batch::Batch::new();
    let inner = read_batch(table);
    outer.sub_batch_no_bind("sub", inner);
    DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: db_name.into(),
        batch: outer.build(),
    }
}

/// Build a request with a single `CreateDb` op (never exempted — always
/// superuser-only).
pub(crate) fn create_db_only_req(db_name: &str, new_db: &str) -> DbRequest {
    let mut b = shamir_query_builder::batch::Batch::new();
    b.create_db("mk", shamir_query_builder::ddl::create_db(new_db));
    DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: db_name.into(),
        batch: b.build(),
    }
}

/// Build a request with a single `Chmod` op, unsigned (the coarse gate
/// must reject this before the HMAC check is ever reached, since alice
/// can never produce a valid tag for a resource she doesn't own).
pub(crate) fn chmod_only_req(db_name: &str, store: &str, table: &str) -> DbRequest {
    let resource = shamir_query_builder::ddl::res::table(db_name, store, table);
    let mut b = shamir_query_builder::batch::Batch::new();
    b.chmod(
        "cm",
        // Unsigned on purpose: the builder requires a tag, so strip it.
        match shamir_query_builder::ddl::chmod(resource, 0o777)
            .hmac("unused")
            .build()
            .expect("build unsigned chmod")
        {
            shamir_query_types::batch::BatchOp::Chmod(mut op) => {
                op.hmac = None;
                shamir_query_types::batch::BatchOp::Chmod(op)
            }
            other => other,
        },
    );
    DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: db_name.into(),
        batch: b.build(),
    }
}

/// Build a request with a single `CreateUser` op, unsigned.
pub(crate) fn create_user_only_req(db_name: &str, new_user: &str) -> DbRequest {
    let mut b = shamir_query_builder::batch::Batch::new();
    b.create_user(
        "cu",
        // Unsigned on purpose: the builder requires a tag, so strip it.
        match shamir_query_builder::ddl::create_user(new_user, "irrelevant-pw")
            .hmac("unused")
            .build()
            .expect("build unsigned create user")
        {
            shamir_query_types::batch::BatchOp::CreateUser(mut op) => {
                op.hmac = None;
                shamir_query_types::batch::BatchOp::CreateUser(op)
            }
            other => other,
        },
    );
    DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: db_name.into(),
        batch: b.build(),
    }
}

/// Build a request with a single `GetBufferConfig` op — one of the 7 ops
/// the REJECTED `is_write()`-based relaxation would have silently
/// exempted; must remain superuser-only under the explicit allowlist.
pub(crate) fn get_buffer_config_only_req(db_name: &str, table: &str) -> DbRequest {
    let mut b = shamir_query_builder::batch::Batch::new();
    b.get_buffer_config("gb", shamir_query_builder::ddl::get_buffer_config(table));
    DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: db_name.into(),
        batch: b.build(),
    }
}

/// Build a request with a single `InternerDump` op.
pub(crate) fn interner_dump_only_req(db_name: &str) -> DbRequest {
    single_batch_op_req(
        db_name,
        "id",
        shamir_query_builder::ddl::interner_dump().build(),
    )
}

/// Build a request with a single `ChangesSince` op.
pub(crate) fn changes_since_only_req(db_name: &str) -> DbRequest {
    let mut b = shamir_query_builder::batch::Batch::new();
    b.changes_since("cs", shamir_query_builder::ddl::changes_since(0));
    DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: db_name.into(),
        batch: b.build(),
    }
}

/// Build a request with a single `ListValidators` op.
pub(crate) fn list_validators_only_req(db_name: &str, table: &str) -> DbRequest {
    let mut b = shamir_query_builder::batch::Batch::new();
    b.list_validators("lv1", shamir_query_builder::ddl::list_validators(table));
    DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: db_name.into(),
        batch: b.build(),
    }
}

/// Build a single-entry `BatchRequest` directly from a `BatchOp` produced
/// by a `shamir-query-builder` `ddl::` constructor. Used for the 3
/// replication introspection ops (`ListPublications`/`ListSubscriptions`/
/// `ReplicationStatus`) which have no `Batch`-builder convenience method
/// yet — `BatchRequest`/`QueryEntry` are the query-builder's own public
/// wire DTOs, so this is still "through the builder", not raw JSON.
pub(crate) fn single_batch_op_req(
    db_name: &str,
    _alias: &str,
    op: shamir_query_types::batch::BatchOp,
) -> DbRequest {
    let mut queries = shamir_collections::TMap::default();
    let slot = 0_u64;
    queries.insert(
        shamir_query_types::read::OpSlot(slot),
        shamir_query_types::batch::QueryEntry {
            op,
            return_result: true,
            after: Vec::new(),
            when: None,
            abort_on_skip: false,
        },
    );
    let batch = shamir_query_types::batch::BatchRequest::default()
        .with_id(0)
        .with_name(None)
        .with_transactional(false)
        .with_isolation(None)
        .with_visibility_wait(None)
        .with_durability(None)
        .with_index_visibility(None)
        .with_queries(queries)
        .with_return_all(true)
        .with_return_only(None)
        .with_limits(Default::default())
        .with_interner_epochs(shamir_collections::TMap::default())
        .with_scopes(Vec::new());
    DbRequest::Execute {
        query_version: CURRENT_QUERY_LANG_VERSION,
        db: db_name.into(),
        batch,
    }
}

/// Build a request with a single `ListPublications` op.
pub(crate) fn list_publications_only_req(db_name: &str) -> DbRequest {
    single_batch_op_req(
        db_name,
        "lp",
        shamir_query_builder::ddl::list_publications(),
    )
}

/// Build a request with a single `ListSubscriptions` op.
pub(crate) fn list_subscriptions_only_req(db_name: &str) -> DbRequest {
    single_batch_op_req(
        db_name,
        "ls",
        shamir_query_builder::ddl::list_subscriptions(),
    )
}

/// Build a request with a single `ReplicationStatus` op.
pub(crate) fn replication_status_only_req(db_name: &str) -> DbRequest {
    single_batch_op_req(
        db_name,
        "rs",
        shamir_query_builder::ddl::replication_status(),
    )
}

pub(crate) async fn cleanup(
    w: &mut (impl AsyncWriteExt + Unpin),
    r: &mut (impl AsyncReadExt + Unpin),
) {
    let _ = w.shutdown().await;
    let mut tmp = [0u8; 1];
    let _ = r.read(&mut tmp).await;
}

// --------------------------------------------------------------------------
// Tests
// --------------------------------------------------------------------------

/// The live dictionary of `db_name`'s `main` repo, fetched by `sid`.
pub(crate) async fn main_scope<R, W>(
    db_name: &str,
    sid: HeldSession,
    next_rid: &mut u32,
    w: &mut W,
    r: &mut R,
) -> ScopeTable
where
    R: tokio::io::AsyncRead + Unpin,
    W: tokio::io::AsyncWrite + Unpin,
{
    let resp = roundtrip(&interner_dump_only_req(db_name), sid, next_rid, w, r).await;
    let DbResponse::Batch { response } = resp else {
        panic!("dictionary dump: {resp:?}");
    };
    let record = response
        .results
        .get(&OpSlot(0))
        .and_then(|result| result.records.first());
    let Some(QueryRecord::TypedReply(reply)) = record else {
        panic!("dictionary dump record: {record:?}");
    };
    let TypedReplyDto::DictionaryReceipt(DictionaryReceipt::Dump(dump)) = reply.as_ref() else {
        panic!("dictionary dump receipt: {reply:?}");
    };
    ScopeTable {
        repo: "main".into(),
        incarnation: dump.incarnation.to_vec(),
    }
}

/// `req` declaring `scope`, as clients send a read.
pub(crate) fn declared(mut req: DbRequest, scope: &ScopeTable) -> DbRequest {
    if let DbRequest::Execute { batch, .. } = &mut req {
        batch.scopes = vec![scope.clone()];
    }
    req
}
