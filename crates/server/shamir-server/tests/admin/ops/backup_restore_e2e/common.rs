//! Shared fixtures for the backup/restore e2e tests: wire structs, server
//! config/launch, TLS+SCRAM login, request round-trip and query builders.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::io::split;
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;
use zeroize::Zeroizing;

use shamir_connect::client::handshake::{HandshakeBuilder, ServerAuthOk};
use shamir_connect::common::envelope::ResponseEnvelope;
use shamir_connect::common::types::{BindingMode, ProtocolVersion, TransportKind};
use shamir_connect::common::username::NormalizedUsername;
use shamir_connect::common::wire::RepoDictionarySnapshot;

use shamir_query_builder::ddl;
use shamir_query_builder::dict::{FieldResolver, LocalFieldDictionary};
use shamir_query_builder::write::Insert;
use shamir_query_types::admin::{DictionaryReceipt, DictionaryTouchReceipt};
use shamir_query_types::read::{FieldId, OpSlot, QueryRecord, ScopeTable, TypedReplyDto};
use shamir_query_types::write::DVal;

use shamir_scram_test_support::{Activation, Binding, HeldSession};
use shamir_transport_tcp::framing::{read_frame, write_frame, MAX_FRAME_SIZE_DEFAULT};
use shamir_transport_tcp::tls::{
    extract_tls_exporter, make_client_config_app_authenticated, AppLayerServerAuth,
};

use shamir_server::config::{
    Config, KdfConfig, ListenerConfig, ListenerKind, LoggingConfig, ObservabilityConfig,
    ProfileKind, SecurityConfig, TlsConfig,
};
use shamir_server::db_handler::{DbRequest, DbResponse};
use shamir_server::server::{BootstrapMode, ServerHandle, ServerLauncher};

#[derive(Serialize, Deserialize)]
pub(crate) struct WireAuthInit {
    pub(crate) user: String,
    #[serde(with = "serde_bytes")]
    pub(crate) client_nonce: Vec<u8>,
    pub(crate) binding_mode: u8,
    pub(crate) version: u8,
}
#[derive(Serialize, Deserialize)]
pub(crate) struct WireClientProof {
    #[serde(with = "serde_bytes")]
    pub(crate) client_proof: Vec<u8>,
}
#[derive(Serialize, Deserialize)]
pub(crate) struct WireAuthOk {
    #[serde(with = "serde_bytes")]
    pub(crate) server_signature: Vec<u8>,
    #[serde(with = "serde_bytes")]
    pub(crate) server_pub_key: Vec<u8>,
    #[serde(with = "serde_bytes")]
    pub(crate) identity_sig: Vec<u8>,
    #[serde(with = "serde_bytes")]
    pub(crate) session_id: Vec<u8>,
    pub(crate) expires_at_ns: u64,
    #[serde(default, with = "serde_bytes")]
    pub(crate) resumption_ticket: Vec<u8>,
    #[serde(default)]
    pub(crate) resumption_expires_at_ns: u64,
    #[serde(default)]
    pub(crate) server_query_version: u8,
    #[serde(default)]
    pub(crate) _rotation_in_progress: Option<shamir_connect::common::wire::RotationInProgressWire>,
    #[serde(default)]
    pub(crate) _kdf_upgrade_required: Option<bool>,
    #[serde(default)]
    pub(crate) dictionaries: Vec<RepoDictionarySnapshot>,
}

pub(crate) fn fast_kdf() -> KdfConfig {
    KdfConfig {
        memory_kb: 19_456,
        time: 2,
        parallelism: 1,
        argon2_version: 0x13,
    }
}

pub(crate) fn make_config(data_dir: PathBuf, port: u16) -> Config {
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
            addr: format!("127.0.0.1:{port}"),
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
        // The default rate allows 2 logins at once during the 60 s boot warmup.
        security: SecurityConfig {
            auth_init_rate_per_second: 1_000,
            ..Default::default()
        },
        audit: Default::default(),
        observability: ObservabilityConfig {
            addr: String::new(),
            allow_public_metrics: false,
        },
        replication: None,
        backup_allowed_roots: None,
        backup: None,
    }
}

pub(crate) async fn launch(data_dir: PathBuf, port: u16, password: &[u8]) -> ServerHandle {
    ServerLauncher {
        config: make_config(data_dir, port),
        node_mode: Default::default(),
        bootstrap: BootstrapMode::Password {
            username: "admin".into(),
            password: Zeroizing::new(password.to_vec()),
        },
    }
    .launch()
    .await
    .expect("launcher boot")
}

pub(crate) async fn login(
    addr: std::net::SocketAddr,
    password: &[u8],
) -> (
    tokio::io::ReadHalf<tokio_rustls::client::TlsStream<TcpStream>>,
    tokio::io::WriteHalf<tokio_rustls::client::TlsStream<TcpStream>>,
    HeldSession,
    Vec<RepoDictionarySnapshot>,
) {
    let username = NormalizedUsername::from_raw("admin").unwrap();
    let connector = TlsConnector::from(
        make_client_config_app_authenticated(AppLayerServerAuth::exporter_bound()).unwrap(),
    );
    let server_name = rustls::pki_types::ServerName::try_from("localhost").unwrap();
    let tcp = TcpStream::connect(addr).await.unwrap();
    let tls = connector.connect(server_name, tcp).await.unwrap();
    let exporter = extract_tls_exporter(&tls).unwrap();
    let (mut r, mut w) = split(tls);

    let hs = HandshakeBuilder::new(username, TransportKind::Tcp, BindingMode::TlsExporter)
        .tls_exporter(exporter)
        .accept_new_host(true)
        .build()
        .unwrap();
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
        .unwrap();

    let ch_bytes = read_frame(&mut r, MAX_FRAME_SIZE_DEFAULT).await.unwrap();
    let challenge = crate::common::decode_signed_challenge(&ch_bytes, &hs);

    let mut password_buf = password.to_vec();
    let (proof, derived, am) = hs
        .process_challenge_version(&challenge, &mut password_buf, ProtocolVersion(2))
        .unwrap();
    write_frame(
        &mut w,
        &rmp_serde::to_vec(&WireClientProof {
            client_proof: proof.to_vec(),
        })
        .unwrap(),
    )
    .await
    .unwrap();

    let ok_bytes = read_frame(&mut r, MAX_FRAME_SIZE_DEFAULT).await.unwrap();
    let ok_wire: WireAuthOk = rmp_serde::from_slice(&ok_bytes).unwrap();
    assert!(ok_wire.dictionaries.is_empty(), "auth_ok stays small");
    let mut sig = [0u8; 32];
    sig.copy_from_slice(&ok_wire.server_signature);
    let mut pub32 = [0u8; 32];
    pub32.copy_from_slice(&ok_wire.server_pub_key);
    let mut id_sig = [0u8; 64];
    id_sig.copy_from_slice(&ok_wire.identity_sig);
    let mut session_id = [0u8; 32];
    session_id.copy_from_slice(&ok_wire.session_id);
    let auth_ok = ServerAuthOk {
        server_signature: sig,
        server_pub_key: pub32,
        identity_sig: id_sig,
        session_id,
        expires_at_ns: ok_wire.expires_at_ns,
        resumption_ticket: None,
        resumption_expires_at_ns: None,
        rotation_in_progress: None,
        kdf_upgrade_required: None,
    };
    let pinned: Arc<std::sync::Mutex<Option<[u8; 32]>>> = Arc::new(std::sync::Mutex::new(None));
    let pinned2 = pinned.clone();
    hs.process_auth_ok(&auth_ok, &derived, &am, |p| {
        *pinned2.lock().unwrap() = Some(*p);
    })
    .unwrap();
    let (session, dictionaries) = Activation::new(
        &derived.client_key,
        &am,
        session_id,
        Binding {
            transport: TransportKind::Tcp,
            mode: BindingMode::TlsExporter,
            exporter,
        },
    )
    .run_with_dictionaries(&mut r, &mut w)
    .await;
    (r, w, session, dictionaries)
}

pub(crate) async fn roundtrip<R, W>(
    req: &DbRequest,
    sid: HeldSession,
    rid: u32,
    w: &mut W,
    r: &mut R,
) -> DbResponse
where
    R: tokio::io::AsyncRead + Unpin,
    W: tokio::io::AsyncWrite + Unpin,
{
    let bytes = shamir_query_types::wire::codec::wire_encode(req).unwrap();
    write_frame(w, &sid.request(rid, bytes)).await.unwrap();
    let resp_bytes = tokio::time::timeout(
        Duration::from_secs(10),
        read_frame(r, MAX_FRAME_SIZE_DEFAULT),
    )
    .await
    .unwrap()
    .unwrap();
    let resp = ResponseEnvelope::from_msgpack(&resp_bytes).unwrap();
    shamir_query_types::wire::codec::wire_decode::<DbResponse>(&resp.res).unwrap()
}

pub(crate) fn create_table_req(name: &str) -> DbRequest {
    let mut b = shamir_query_builder::batch::Batch::new();
    b.create_table("tb", shamir_query_builder::ddl::create_table(name));
    DbRequest::Execute {
        query_version: shamir_server::version::CURRENT_QUERY_LANG_VERSION,
        db: "default".into(),
        batch: b.build(),
    }
}
/// Field names the fixture rows carry.
pub(crate) const ROW_FIELDS: [&str; 2] = ["sku", "qty"];

/// Fixture database / repository the wire tests write into (`TableRef::new`
/// defaults the repo to `"main"`).
pub(crate) const FIXTURE_DB: &str = "default";
pub(crate) const FIXTURE_REPO: &str = "main";

/// The authorization-delivered dictionary snapshot for the fixture repo,
/// lowered into a client-side [`LocalFieldDictionary`]. Asserts the snapshot
/// is complete (the fixture never bootstraps via op 60: small dictionary,
/// no frame-budget overflow).
pub(crate) fn fixture_dictionary(
    dicts: &[RepoDictionarySnapshot],
) -> (LocalFieldDictionary, [u8; 16]) {
    let snapshot = dicts
        .iter()
        .find(|s| s.database == FIXTURE_DB && s.repo == FIXTURE_REPO)
        .unwrap_or_else(|| {
            panic!(
                "no authorization dictionary snapshot delivered for ({FIXTURE_DB}, {FIXTURE_REPO})"
            )
        });
    assert!(
        snapshot.complete,
        "fixture dictionary snapshot for {FIXTURE_REPO} is incomplete (entries omitted)"
    );
    let mut dict = LocalFieldDictionary::new();
    for (id, name) in &snapshot.entries {
        let id = FieldId::new(*id).expect("snapshot field id");
        dict.touch(name, id).expect("snapshot dictionary touch");
    }
    (dict, snapshot.incarnation)
}

/// The numeric field id of `name` in the delivered snapshot for the fixture
/// repo.
fn snapshot_field_id(dicts: &[RepoDictionarySnapshot], name: &str) -> FieldId {
    let snapshot = dicts
        .iter()
        .find(|s| s.database == FIXTURE_DB && s.repo == FIXTURE_REPO)
        .unwrap_or_else(|| {
            panic!(
                "no authorization dictionary snapshot delivered for ({FIXTURE_DB}, {FIXTURE_REPO})"
            )
        });
    let id = snapshot
        .entries
        .iter()
        .find(|(_, spelling)| spelling == name)
        .map(|(id, _)| *id)
        .unwrap_or_else(|| panic!("field {name:?} is not in the delivered dictionary"));
    FieldId::new(id).expect("snapshot field id")
}

/// A string field of a numeric-wire reply row (`QueryRecord::Full` carries
/// id-keyed `DVal` maps), read through the delivered dictionary snapshot.
pub(crate) fn row_str<'a>(
    record: &'a QueryRecord,
    dicts: &[RepoDictionarySnapshot],
    name: &str,
) -> Option<&'a str> {
    match record {
        QueryRecord::Full(DVal::Map(fields), _) => {
            match fields.get(&snapshot_field_id(dicts, name)) {
                Some(DVal::String(value)) => Some(value.as_str()),
                _ => None,
            }
        }
        other => other.get_value_str(name),
    }
}

/// An integer field of a numeric-wire reply row, read through the delivered
/// dictionary snapshot.
pub(crate) fn row_i64(
    record: &QueryRecord,
    dicts: &[RepoDictionarySnapshot],
    name: &str,
) -> Option<i64> {
    match record {
        QueryRecord::Full(DVal::Map(fields), _) => {
            match fields.get(&snapshot_field_id(dicts, name)) {
                Some(DVal::Int(value)) => Some(*value),
                _ => None,
            }
        }
        other => other.get_value_i64(name),
    }
}

/// Register `missing` field names against the server interner (control op
/// 61) and merge the minted ids into `dict`, fenced on the delivered
/// dictionary `incarnation`. Validates the reply is typed record 21 kind 61
/// carrying the exact fence and one id per requested name.
pub(crate) async fn touch_fields<R, W>(
    dict: &mut LocalFieldDictionary,
    incarnation: [u8; 16],
    missing: &[&str],
    sid: HeldSession,
    rid: u32,
    w: &mut W,
    r: &mut R,
) where
    R: tokio::io::AsyncRead + Unpin,
    W: tokio::io::AsyncWrite + Unpin,
{
    assert!(!missing.is_empty(), "touch called with no missing fields");
    let mut b = shamir_query_builder::batch::Batch::new();
    let handle = b.op(
        "_touch",
        ddl::interner_touch(missing.iter().copied())
            .repo(FIXTURE_REPO)
            .incarnation(incarnation),
    );
    let slot = OpSlot(handle.slot());
    let req = DbRequest::Execute {
        query_version: shamir_server::version::CURRENT_QUERY_LANG_VERSION,
        db: FIXTURE_DB.into(),
        batch: b.build(),
    };
    let resp = roundtrip(&req, sid, rid, w, r).await;
    let DbResponse::Batch { response } = resp else {
        panic!("interner touch returned a non-batch response: {resp:?}");
    };
    let result = response
        .results
        .get(&slot)
        .unwrap_or_else(|| panic!("interner touch: missing result for slot {:?}", slot));
    let [record] = result.records.as_slice() else {
        panic!(
            "interner touch: expected exactly one reply record 21, got {}",
            result.records.len()
        );
    };
    let QueryRecord::TypedReply(reply) = record else {
        panic!("interner touch: expected typed reply record 21, got {record:?}");
    };
    let TypedReplyDto::DictionaryReceipt(DictionaryReceipt::Touch(touch)) = reply.as_ref() else {
        panic!("interner touch: expected DictionaryReceipt kind 61, got {reply:?}");
    };
    let touch: &DictionaryTouchReceipt = touch;
    assert_eq!(
        touch.incarnation, incarnation,
        "interner touch reply incarnation moved off the delivered fence"
    );
    assert_eq!(
        touch.ids.len(),
        missing.len(),
        "interner touch reply id count mismatch"
    );
    for (name, id) in missing.iter().zip(&touch.ids) {
        let id = FieldId::new(*id).expect("touch minted id");
        dict.touch(name, id).expect("touch dictionary insert");
    }
}

/// One fixture row: target table plus the `sku`/`qty` values.
pub(crate) struct FixtureRow<'a> {
    pub(crate) table: &'a str,
    pub(crate) sku: &'a str,
    pub(crate) qty: i64,
}

/// Write one row (`sku`/`qty`) on the numeric wire: lowers the row keys
/// through the authorization-delivered dictionary (op-61 touch for names
/// not yet interned), attaches the repo scope with the REAL 16-byte
/// dictionary incarnation, and round-trips the batch. Returns the write
/// response. The touch, when needed, takes `rid` and the write the next id,
/// so this must be the last request of its connection.
pub(crate) async fn write_row<R, W>(
    dicts: &[RepoDictionarySnapshot],
    row: FixtureRow<'_>,
    sid: HeldSession,
    rid: u32,
    w: &mut W,
    r: &mut R,
) -> DbResponse
where
    R: tokio::io::AsyncRead + Unpin,
    W: tokio::io::AsyncWrite + Unpin,
{
    let (mut dict, incarnation) = fixture_dictionary(dicts);
    let mut rid = rid;
    let missing: Vec<&str> = ROW_FIELDS
        .iter()
        .copied()
        .filter(|name| dict.field(name).is_err())
        .collect();
    if !missing.is_empty() {
        touch_fields(&mut dict, incarnation, &missing, sid, rid, w, r).await;
        rid += 1;
    }
    let mut b = shamir_query_builder::batch::Batch::new();
    b.scopes([ScopeTable {
        repo: FIXTURE_REPO.into(),
        incarnation: incarnation.to_vec(),
    }]);
    b.op(
        "ins",
        Insert::with_repo(FIXTURE_REPO, row.table)
            .row(shamir_query_builder::doc! { "sku" => row.sku, "qty" => row.qty })
            .build(&dict)
            .expect("row lowers through the delivered dictionary"),
    );
    let req = DbRequest::Execute {
        query_version: shamir_server::version::CURRENT_QUERY_LANG_VERSION,
        db: FIXTURE_DB.into(),
        batch: b.build(),
    };
    roundtrip(&req, sid, rid, w, r).await
}
pub(crate) fn read_req(table: &str, dicts: &[RepoDictionarySnapshot]) -> DbRequest {
    let (_, incarnation) = fixture_dictionary(dicts);
    let mut b = shamir_query_builder::batch::Batch::new();
    b.scopes([ScopeTable {
        repo: FIXTURE_REPO.into(),
        incarnation: incarnation.to_vec(),
    }]);
    b.try_query("rd", shamir_query_builder::Query::from(table))
        .expect("query registers");
    DbRequest::Execute {
        query_version: shamir_server::version::CURRENT_QUERY_LANG_VERSION,
        db: "default".into(),
        batch: b.build(),
    }
}
