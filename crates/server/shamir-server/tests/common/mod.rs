//! Shared live-server harness for integration tests.
//!
//! Mounted once per group binary and used via `use crate::common;`.
//!
//! The harness is the dedup of ~10 `*_e2e.rs` files that each inlined
//! the same `fast_kdf()` + `make_test_config()` + `ServerLauncher { ...
//! }.launch()` sequence (~30 LOC apiece). The full migration sweep
//! happens in follow-up commits — Stage 1 only migrates a handful of
//! representative files to lock the helper's shape in.
//!
//! The deferred SCRAM connect / resume bench in
//! `benches/wire_latencies.rs` (Group 2) is the second consumer; since
//! `[[bench]]` targets cannot reach into `tests/common/`, the bench
//! mirrors this file locally — see `benches/common.rs` in the Stage-2
//! commit.

// Each test crate uses only a subset of these items — silence the
// per-crate dead-code lint at the module boundary.
#![allow(dead_code)]

use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Deserialize;
use tempfile::TempDir;
use zeroize::Zeroizing;

use shamir_connect::client::handshake::{ClientHandshake, ServerChallenge, ServerChallengeV2};
use shamir_connect::common::kdf_params::KdfParams;
use shamir_server::config::{
    Config, KdfConfig, ListenerConfig, ListenerKind, LoggingConfig, ObservabilityConfig,
    ProfileKind, SecurityConfig, TlsConfig,
};
use shamir_server::server::{BootstrapMode, ServerHandle, ServerLauncher};

pub mod timeouts;

#[derive(Deserialize)]
struct WireChallengeV2 {
    #[serde(with = "serde_bytes")]
    salt: Vec<u8>,
    memory_kb: u32,
    time: u32,
    parallelism: u32,
    argon2_version: u8,
    #[serde(with = "serde_bytes")]
    server_nonce: Vec<u8>,
    #[serde(with = "serde_bytes")]
    server_pub_key: Vec<u8>,
    #[serde(with = "serde_bytes")]
    challenge_sig: Vec<u8>,
    #[serde(with = "serde_bytes")]
    challenge_rotation: Vec<u8>,
}

/// Decode a v2 challenge and verify its signed identity before callers derive
/// any password material.
pub fn decode_signed_challenge(bytes: &[u8], handshake: &ClientHandshake) -> ServerChallenge {
    assert_eq!(
        bytes.first(),
        Some(&0x99),
        "v2 challenge must have nine fields"
    );
    let wire: WireChallengeV2 = rmp_serde::from_slice(bytes).expect("decode v2 challenge");
    let challenge = ServerChallenge {
        salt: wire
            .salt
            .as_slice()
            .try_into()
            .expect("16-byte challenge salt"),
        kdf_params: KdfParams {
            memory_kb: wire.memory_kb,
            time: wire.time,
            parallelism: wire.parallelism,
            argon2_version: wire.argon2_version,
        },
        server_nonce: wire
            .server_nonce
            .as_slice()
            .try_into()
            .expect("32-byte server nonce"),
    };
    let signed = ServerChallengeV2 {
        challenge,
        server_pub_key: Some(
            wire.server_pub_key
                .as_slice()
                .try_into()
                .expect("32-byte server public key"),
        ),
        challenge_sig: Some(
            wire.challenge_sig
                .as_slice()
                .try_into()
                .expect("64-byte challenge signature"),
        ),
        challenge_rotation: if wire.challenge_rotation.is_empty() {
            None
        } else {
            Some(
                shamir_connect::common::wire::ChallengeRotationWire::decode(
                    &wire.challenge_rotation,
                )
                .and_then(|rotation| rotation.into_payload())
                .expect("valid challenge identity rotation"),
            )
        },
    };
    let now_ns = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock after Unix epoch")
        .as_nanos()
        .try_into()
        .expect("Unix nanoseconds fit u64");
    handshake
        .verify_challenge_identity(&signed, now_ns)
        .expect("verify signed challenge identity");
    signed.challenge
}

/// Spec-floor Argon2id parameters — fast enough for tests, real enough
/// that the full KDF code path runs.
pub fn fast_kdf() -> KdfConfig {
    KdfConfig {
        memory_kb: 19_456,
        time: 2,
        parallelism: 1,
        argon2_version: 0x13,
    }
}

/// Build a minimal single-TCP-listener `Config` rooted at `temp`.
///
/// `addr` is passed through verbatim — pass `"127.0.0.1:0"` to let the
/// OS pick a free port (recovered via
/// `ServerHandle::first_tls_exporter_addr()`), or a fixed port for
/// benches that need deterministic targets.
pub fn make_test_config(temp: &TempDir, addr: &str) -> Config {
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
            addr: addr.to_string(),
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

/// Local-IPC listener address for `kind: unix` test configs. On Unix, a
/// socket path inside `temp`. On Windows, a Named Pipe name — unique per
/// call via `temp`'s own randomly-generated directory name (there is no
/// filesystem meaning to a pipe name on Windows, so `temp` is reused
/// purely as a source of per-test uniqueness, not a real path).
pub fn ipc_test_addr(temp: &TempDir) -> String {
    #[cfg(unix)]
    {
        temp.path()
            .join("shamir-test.sock")
            .to_string_lossy()
            .into_owned()
    }
    #[cfg(windows)]
    {
        let tag = temp
            .path()
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("shamir-test");
        format!(r"\\.\pipe\{tag}")
    }
}

/// Build a minimal single-`kind: unix`-listener `Config` rooted at `temp`.
pub fn make_ipc_test_config(temp: &TempDir, addr: &str) -> Config {
    Config {
        durability: Default::default(),
        listeners: vec![ListenerConfig {
            kind: ListenerKind::Unix,
            addr: addr.to_string(),
            profile: Some(ProfileKind::Plain),
            path: None,
            kdf_override: None,
            browser_origin_allowlist: vec![],
            authority: None,
        }],
        ..make_test_config(temp, "127.0.0.1:0")
    }
}

/// Spawn a fresh server with a single `kind: unix` local-IPC listener and
/// an `admin` superuser bootstrapped to `password`. Returns the
/// [`ServerHandle`] whose `first_ipc_path()` exposes the bound socket
/// path / pipe name.
///
/// The caller owns `temp` and must keep it alive for the duration of
/// the test — dropping it deletes the data dir (and, on Unix, the socket
/// file) out from under the running server.
pub async fn spawn_ipc_with_password(
    temp: &TempDir,
    admin_password: &[u8],
    addr: &str,
) -> ServerHandle {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let config = make_ipc_test_config(temp, addr);
    let bootstrap = BootstrapMode::Password {
        username: "admin".into(),
        password: Zeroizing::new(admin_password.to_vec()),
    };
    ServerLauncher {
        config,
        bootstrap,
        node_mode: Default::default(),
    }
    .launch()
    .await
    .expect("launcher boot")
}

/// Build a minimal single-TCP-listener `Config` with `profile: plain`
/// (no TLS, `binding_mode = 0x00`) rooted at `temp`. Per TRANSPORT_TCP
/// §2.2, `Config::validate` only accepts a `plain` profile on a loopback
/// `addr` — pass e.g. `"127.0.0.1:0"`.
pub fn make_plain_test_config(temp: &TempDir, addr: &str) -> Config {
    Config {
        durability: Default::default(),
        listeners: vec![ListenerConfig {
            kind: ListenerKind::Tcp,
            addr: addr.to_string(),
            profile: Some(ProfileKind::Plain),
            path: None,
            kdf_override: None,
            browser_origin_allowlist: vec![],
            authority: None,
        }],
        ..make_test_config(temp, addr)
    }
}

/// Spawn a fresh server with a single `profile: plain` TCP listener and
/// an `admin` superuser bootstrapped to `password`. Returns the
/// [`ServerHandle`] whose `first_tls_exporter_addr()` exposes the bound
/// port (the name is generic despite this listener being plain — it just
/// returns the first bound address).
///
/// The caller owns `temp` and must keep it alive for the duration of
/// the test — dropping it deletes the data dir out from under the
/// running server.
pub async fn spawn_plain_with_password(
    temp: &TempDir,
    admin_password: &[u8],
    addr: &str,
) -> ServerHandle {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let config = make_plain_test_config(temp, addr);
    let bootstrap = BootstrapMode::Password {
        username: "admin".into(),
        password: Zeroizing::new(admin_password.to_vec()),
    };
    ServerLauncher {
        config,
        bootstrap,
        node_mode: Default::default(),
    }
    .launch()
    .await
    .expect("launcher boot")
}

/// Spawn a fresh server with an `admin` superuser bootstrapped to
/// `password`. Returns the [`ServerHandle`] handle whose
/// `first_tls_exporter_addr()` exposes the bound port.
///
/// The caller owns `temp` and must keep it alive for the duration of
/// the test — dropping it deletes the data dir out from under the
/// running server.
pub async fn spawn_with_password(
    temp: &TempDir,
    admin_password: &[u8],
    addr: &str,
) -> ServerHandle {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let config = make_test_config(temp, addr);
    let bootstrap = BootstrapMode::Password {
        username: "admin".into(),
        password: Zeroizing::new(admin_password.to_vec()),
    };
    ServerLauncher {
        config,
        bootstrap,
        node_mode: Default::default(),
    }
    .launch()
    .await
    .expect("launcher boot")
}

/// Convenience: spawn on an OS-assigned port (`127.0.0.1:0`).
pub async fn spawn_ephemeral(temp: &TempDir, admin_password: &[u8]) -> ServerHandle {
    spawn_with_password(temp, admin_password, "127.0.0.1:0").await
}

/// Spawn a fresh server with an `admin` superuser bootstrapped via
/// [`BootstrapMode::RandomToken`] (default username, default
/// `data_dir/bootstrap_token.txt` path — no override). Returns the
/// [`ServerHandle`] plus the generated token (read back off disk), so the
/// caller can use it as the login password.
///
/// The caller owns `temp` and must keep it alive for the duration of the
/// test — dropping it deletes the data dir out from under the running
/// server.
pub async fn spawn_with_random_token(temp: &TempDir, addr: &str) -> (ServerHandle, String) {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let config = make_test_config(temp, addr);
    let bootstrap = BootstrapMode::RandomToken {
        username: None,
        token_path: None,
    };
    let handle = ServerLauncher {
        config,
        bootstrap,
        node_mode: Default::default(),
    }
    .launch()
    .await
    .expect("launcher boot");
    let token = std::fs::read_to_string(temp.path().join("bootstrap_token.txt"))
        .expect("bootstrap token file must exist right after boot");
    (handle, token)
}

/// FK1 — build a repo-identified dictionary scope for `(db, repo)` from the
/// client's interner cache: dump the repo's published `(name, id)`
/// dictionary once, touch any requested spelling that is not yet interned,
/// and return the [`shamir_query_builder::RepoDictionaryScope`] whose
/// `[repo, Inc]` table the batch builder attaches automatically (§B.6).
/// Field ids come only from the server.
pub async fn repo_field_dict(
    client: &shamir_client::Client,
    db: &str,
    repo: &str,
    names: &[&str],
) -> std::rc::Rc<dyn shamir_query_builder::dict::FieldResolver> {
    client
        .dump_repo(db, repo)
        .await
        .expect("interner dump must succeed");
    let missing: Vec<&str> = names
        .iter()
        .copied()
        .filter(|name| client.resolve_field(db, repo, name).is_none())
        .collect();
    if !missing.is_empty() {
        client
            .touch_fields(db, repo, &missing)
            .await
            .expect("interner touch must succeed");
    }
    for name in names {
        assert!(
            client.resolve_field(db, repo, name).is_some(),
            "field {name:?} missing from the {db}.{repo} dictionary"
        );
    }
    let scope = client
        .repo_scope(db, repo)
        .expect("dump must deliver the dictionary scope and incarnation");
    std::rc::Rc::new(scope)
}

/// Read a named string field from a response row. Numeric wire rows arrive
/// as the id-keyed tag-22 `shamir_query_types::read::QueryRecord::Full`; resolve the spelling through
/// the repo dictionary scope to the exact field id. De-interned `Direct`
/// rows are accepted too.
pub fn record_str<'a>(
    record: &'a shamir_query_types::read::QueryRecord,
    dict: &dyn shamir_query_builder::dict::FieldResolver,
    field: &str,
) -> Option<&'a str> {
    match record {
        shamir_query_types::read::QueryRecord::Direct(value) => {
            value.get(field).and_then(|v| v.as_str())
        }
        shamir_query_types::read::QueryRecord::Full(
            shamir_query_types::write::DVal::Map(fields),
            _,
        ) => {
            let id = shamir_query_builder::dict::FieldResolver::field(dict, field).ok()?;
            match fields.get(&id)? {
                shamir_query_types::write::DVal::String(value) => Some(value.as_str()),
                _ => None,
            }
        }
        _ => None,
    }
}

/// Read a named signed-integer field from a response row (`Direct` or the
/// numeric id-keyed tag-22 `shamir_query_types::read::QueryRecord::Full`).
pub fn record_i64(
    record: &shamir_query_types::read::QueryRecord,
    dict: &dyn shamir_query_builder::dict::FieldResolver,
    field: &str,
) -> Option<i64> {
    match record {
        shamir_query_types::read::QueryRecord::Direct(value) => {
            value.get(field).and_then(|v| v.as_i64())
        }
        shamir_query_types::read::QueryRecord::Full(
            shamir_query_types::write::DVal::Map(fields),
            _,
        ) => {
            let id = shamir_query_builder::dict::FieldResolver::field(dict, field).ok()?;
            match fields.get(&id)? {
                shamir_query_types::write::DVal::Int(value) => Some(*value),
                _ => None,
            }
        }
        _ => None,
    }
}
