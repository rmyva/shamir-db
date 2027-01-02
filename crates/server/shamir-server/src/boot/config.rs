//! Ktav-based configuration schema for the ShamirDB v1 production server.
//!
//! The server is driven entirely by a single `shamir-server.ktav` file —
//! data dir, logging level, KDF parameters, listener bindings, TLS cert/key
//! paths — all loaded through [`Config::from_file`] and then sanity-checked
//! by [`Config::validate`] before any sockets are bound.
//!
//! # Schema
//!
//! ```ktav
//! data_dir: /var/lib/shamir-db
//!
//! logging: {
//!     level: info
//! }
//!
//! kdf_defaults: {
//!     memory_kb: 131072    # 128 MB (spec §3.7 default)
//!     time: 4
//!     parallelism: 1
//!     argon2_version: 19   # 0x13
//! }
//!
//! argon2_concurrent_max: 6
//!
//! # Memory of all read caches together; 0 turns read caching off.
//! read_cache: {
//!     max_bytes: 536870912
//! }
//!
//! listeners: [
//!     {
//!         kind: tcp
//!         addr: 0.0.0.0:7331
//!         profile: tls_exporter
//!     }
//!     {
//!         kind: ws
//!         addr: 0.0.0.0:7333
//!         profile: tls_no_export
//!         path: /shamir/v1/browser
//!         browser_origin_allowlist: [
//!             https://app.example.com
//!         ]
//!     }
//! ]
//!
//! tls: {
//!     cert_path: /var/lib/shamir-db/cert.pem
//!     key_path:  /var/lib/shamir-db/key.pem
//! }
//! ```
//!
//! # Validation rules (per spec §3.7.2, §8, §9, TRANSPORT_TCP §2.2)
//!
//! - Listener `addr` must parse as a valid `SocketAddr`.
//! - `kind: http` was removed with the API-token surface and is rejected at parse time.
//! - `kind: ws` requires `path` starting with `/`.
//! - `profile: plain` may only bind loopback (127.0.0.0/8 or ::1).
//! - `kind: ws` + `profile: tls_no_export` (browser binding_mode = 0x02)
//!   REQUIRES a non-empty `browser_origin_allowlist` (per spec §9 origin
//!   pinning).
//! - All `KdfConfig` blocks must satisfy the §3.7.2 floor:
//!   `memory_kb >= 19_456`, `time >= 2`, `parallelism >= 1`,
//!   `argon2_version == 0x13`.
//! - `argon2_concurrent_max` must be in `1..=1024`.
//
// Wave-1 deliverable. Consumed by `connection.rs` (listener spawn) and
// `main.rs` (boot path).

use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use shamir_connect::common::types::limits::{KDF_MAX_MEMORY_KB, KDF_MAX_PARALLEL, KDF_MAX_TIME};
use shamir_query_types::batch::BatchLimits;

pub use shamir_sync::config_error::ConfigError;

pub use crate::durability::DurabilityConfig;
pub use crate::transactions_config::TransactionsConfig;
pub use shamir_server_security::config::LoggingConfig;

#[path = "config/diagnostics/backup_online/schedule/config.rs"]
mod backup_schedule;
#[cfg(test)]
#[path = "config/tests/backup_schedule_tests.rs"]
mod backup_schedule_tests;
mod check;
pub mod diagnostics;
mod jack_listener;
mod limits;
mod sections;
#[cfg(test)]
mod tests;

pub use jack_listener::{JackEncryptionConfig, JackListenerConfig};

pub use backup_schedule::{
    BackupRetentionConfig, BackupScheduleConfig, DailyWindow, ResolvedSchedule,
};

#[cfg(test)]
pub(crate) use limits::resolve_worker_threads;
pub use limits::{
    worker_threads, CursorLimitsConfig, QueryLimitsConfig, ReadCacheConfig, TxLimitsConfig,
    WORKER_THREADS_ENV,
};

/// Top-level configuration as loaded from the `.ktav` file.
///
/// Strict schema: unknown top-level keys fail at parse time (typo `durabilty:` → boot error).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    /// Root directory for durable state (server_meta, user_directory,
    /// audit log, fjall databases).
    pub data_dir: PathBuf,
    /// Server-default WAL policy.
    #[serde(default)]
    #[serde(deserialize_with = "sections::durability")]
    pub durability: DurabilityConfig,
    #[serde(default)]
    #[serde(deserialize_with = "sections::transactions")]
    pub transactions: TransactionsConfig,
    /// Ceiling on the memory of all read caches together.
    #[serde(default)]
    #[serde(deserialize_with = "sections::read_cache")]
    pub read_cache: ReadCacheConfig,
    /// Tracing / logging configuration.
    #[serde(default)]
    #[serde(deserialize_with = "sections::logging")]
    pub logging: LoggingConfig,
    /// Default KDF parameters applied to every listener that does not
    /// override them.
    #[serde(deserialize_with = "sections::kdf_defaults")]
    pub kdf_defaults: KdfConfig,
    /// Server-wide cap on concurrent Argon2id derivations (default: 6).
    #[serde(default = "default_argon2_max")]
    pub argon2_concurrent_max: u32,
    /// One entry per network endpoint the server should expose.
    #[serde(deserialize_with = "sections::listeners")]
    pub listeners: Vec<ListenerConfig>,
    /// TLS material for the TLS-bearing listeners.
    #[serde(deserialize_with = "sections::tls")]
    pub tls: TlsConfig,
    /// Connection / per-request security knobs.
    #[serde(default)]
    #[serde(deserialize_with = "sections::security")]
    pub security: SecurityConfig,
    /// Audit log knobs (rotation, retention).
    #[serde(default)]
    #[serde(deserialize_with = "sections::audit")]
    pub audit: AuditConfig,
    /// Observability HTTP server (`/healthz` etc.). Empty block = bind
    /// to default loopback `127.0.0.1:9090`. Set `addr = ""` to disable.
    #[serde(default)]
    #[serde(deserialize_with = "sections::observability")]
    pub observability: ObservabilityConfig,
    /// Optional follower-replication settings. When the whole `replication`
    /// block is omitted the field is `None` — the `SubscriptionSupervisor`
    /// still boots (so a subscription added at runtime is picked up), but a
    /// subscription that needs to reach an upstream cannot connect until
    /// replicator credentials are configured. Omitting the block MUST NOT
    /// break existing configs (that is why the field is optional).
    #[serde(default)]
    #[serde(deserialize_with = "sections::replication")]
    pub replication: Option<ReplicationConfig>,
    #[serde(default)]
    #[serde(deserialize_with = "sections::backup")]
    pub backup: Option<BackupScheduleConfig>,
    /// Optional allowlist of absolute root directories an operator-started
    /// online backup destination must live under. Absent/`None` keeps the
    /// historical behaviour: the destination is validated only against the
    /// source data dir. When set, EVERY configured root must already exist
    /// as an absolute directory and the destination must resolve inside one
    /// of them (see the backup_online `validate_allowed_destination`
    /// helper); a configuration with no valid root denies every manual
    /// backup. Scheduled runs are unaffected.
    #[serde(default)]
    pub backup_allowed_roots: Option<Vec<PathBuf>>,
}

pub use crate::replication::{ReplicationConfig, UpstreamPins};

/// Observability HTTP server (`/healthz`, `/readyz`, `/metrics`, `/info`).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ObservabilityConfig {
    /// Bind address. Default `127.0.0.1:9090`. Empty string disables
    /// the server entirely (no port bound, no metrics endpoint, no
    /// liveness probe — typically you don't want this in production).
    #[serde(default = "default_observability_addr")]
    pub addr: String,
    /// M-tier audit M5: explicit opt-in required to bind the
    /// observability server to a non-loopback `addr`. Defaults to
    /// `false` — a non-loopback `addr` is rejected at boot unless this
    /// is set. `/metrics` exposes `auth_attempts_total` labelled by
    /// result (including `locked_out`), a useful side-channel for
    /// distributed credential probing, so operators that need a public
    /// scrape endpoint must opt in explicitly and front the port with
    /// reverse-proxy auth (bearer token, mTLS, or IP allowlist).
    #[serde(default)]
    pub allow_public_metrics: bool,
}

impl Default for ObservabilityConfig {
    fn default() -> Self {
        Self {
            addr: default_observability_addr(),
            allow_public_metrics: false,
        }
    }
}

fn default_observability_addr() -> String {
    "127.0.0.1:9090".to_string()
}

/// Audit log file management.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AuditConfig {
    /// Max size of the active audit log file before it is
    /// rotated. `0` disables rotation. Default 100 MB.
    #[serde(default = "default_audit_max_size_mb")]
    pub max_file_size_mb: u64,
    /// Delete rotated audit files older than this. `0` disables cleanup
    /// (operator manages retention out-of-band). Default 30 days.
    #[serde(default = "default_audit_retention_days")]
    pub retention_days: u32,
}

impl Default for AuditConfig {
    fn default() -> Self {
        Self {
            max_file_size_mb: default_audit_max_size_mb(),
            retention_days: default_audit_retention_days(),
        }
    }
}

fn default_audit_max_size_mb() -> u64 {
    100
}
fn default_audit_retention_days() -> u32 {
    30
}

/// Connection-level security limits — apply to every listener.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SecurityConfig {
    /// Slow-loris defence: max wall-clock time to wait for the client's
    /// `auth_init` after the TLS handshake completes. Real clients send
    /// it within ~50 ms; the default 5 s is comfortably above network
    /// jitter while still cutting attackers off quickly.
    #[serde(default)]
    #[serde(deserialize_with = "sections::connection")]
    pub connection: ConnectionSecurity,
    /// Hard caps on per-batch resources. Applied as a max — the client's
    /// `BatchRequest.limits` may shrink them, but cannot exceed.
    #[serde(default)]
    #[serde(deserialize_with = "sections::query_limits")]
    pub query_limits: QueryLimitsConfig,
    /// Hard cap on per-interactive-tx staged bytes.
    #[serde(default)]
    #[serde(deserialize_with = "sections::tx")]
    pub tx: TxLimitsConfig,
    /// FG-5b — hard caps on server-side result cursors (per-session count,
    /// idle-timeout eviction).
    #[serde(default)]
    #[serde(deserialize_with = "sections::cursors")]
    pub cursors: CursorLimitsConfig,
    /// Experimental listener for signed mcp-jack requests over HTTP. Off by
    /// default.
    #[serde(default)]
    #[serde(deserialize_with = "sections::jack_listener")]
    pub jack_listener: JackListenerConfig,
    /// Per-subnet `auth_init` rate limit (token-bucket, spec §8).
    /// Each `/24` IPv4 or `/64` IPv6 subnet gets this many tokens per
    /// second. Default 10. Must be in `1..=100_000`.
    #[serde(default = "default_auth_init_rate_per_second")]
    pub auth_init_rate_per_second: u32,
    /// Owner-private root directory for online logical-export artifacts.
    /// MUST be an absolute path OUTSIDE `data_dir`; actual validation
    /// (existence, permissions, placement) happens at boot in a separate
    /// root module — this config layer only parses and carries it.
    /// `None` (the default) means the online export operations refuse
    /// with a typed "not configured" error.
    #[serde(default)]
    pub export_root: Option<PathBuf>,
    /// Optional session-authenticated HTTPS REST listener. Disabled by
    /// default; TLS is mandatory (the listener always serves the shared
    /// `tls` material over TLS 1.3 with no plaintext mode and no login route).
    #[serde(default)]
    #[serde(deserialize_with = "sections::rest_listener")]
    pub rest_listener: Option<RestListenerConfig>,
}

/// Optional session-authenticated HTTPS REST listener. Disabled by
/// default; TLS is mandatory (the listener always serves the shared
/// `tls` material over TLS 1.3 with no plaintext mode and no login route).
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct RestListenerConfig {
    /// Whether the REST listener is started. Default `false`.
    #[serde(default)]
    pub enabled: bool,
    /// Bind socket address (`host:port`); required when `enabled`.
    #[serde(default)]
    pub addr: String,
    /// Canonical lowercase external authority (`host[:port]`) bound into
    /// the REST session audience `rest:<authority>`; required when `enabled`.
    /// A port of `0` stands for the bound port.
    #[serde(default)]
    pub authority: String,
    /// Lifetime of a one-use REST nonce, `1..=30000` ms. Default `30000`.
    #[serde(default = "default_rest_nonce_ttl_ms")]
    pub nonce_ttl_ms: u32,
}

fn default_rest_nonce_ttl_ms() -> u32 {
    30_000
}

impl Default for SecurityConfig {
    fn default() -> Self {
        Self {
            connection: Default::default(),
            query_limits: Default::default(),
            tx: Default::default(),
            cursors: Default::default(),
            auth_init_rate_per_second: default_auth_init_rate_per_second(),
            export_root: None,
            rest_listener: None,
            jack_listener: JackListenerConfig::default(),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConnectionSecurity {
    /// Slow-loris timeout for `auth_init` in milliseconds. Default 5000.
    ///
    /// This same timeout is also applied to the TLS handshake and (for WS
    /// listeners) the WebSocket upgrade that precede `auth_init` — closing
    /// the unauthenticated slow-loris window identified in audit §2a /
    /// top-5 #4. See `accept_loop_*` in `server_launcher/launch.rs`.
    #[serde(default = "default_auth_init_timeout_ms")]
    pub auth_init_timeout_ms: u64,
    /// Global hard cap on simultaneously-active connections across all
    /// listeners. Reached → server closes the new TCP socket immediately
    /// (TCP RST, no TLS handshake) so an attacker can't waste server CPU
    /// on TLS for connections that won't be served. Default 1000.
    /// Unauthenticated connections are also capped at half this value (min 1).
    #[serde(default = "default_max_active_connections")]
    pub max_active_connections: usize,
    /// Per-source-IP cap on simultaneously-active connections. Default
    /// 100. Bounds a single attacker host to a small fraction of the
    /// global cap — without this, one IP can occupy the entire
    /// `max_active_connections` budget with slow-loris sockets and starve
    /// every legitimate client (audit §2a / top-5 #4). `0` = no per-IP
    /// limit (mirrors `max_active_connections`'s convention). One IPv4 or
    /// IPv6 `/64` is one host; an IPv6 `/48` is also capped at 2× this value.
    /// Clients behind a NAT or routed `/64` share a count. The `/48` cap
    /// defaults to 200.
    #[serde(default = "default_max_active_connections_per_ip")]
    pub max_active_connections_per_ip: usize,
}

impl Default for ConnectionSecurity {
    fn default() -> Self {
        Self {
            auth_init_timeout_ms: default_auth_init_timeout_ms(),
            max_active_connections: default_max_active_connections(),
            max_active_connections_per_ip: default_max_active_connections_per_ip(),
        }
    }
}

fn default_auth_init_timeout_ms() -> u64 {
    5_000
}

fn default_max_active_connections() -> usize {
    1_000
}

fn default_max_active_connections_per_ip() -> usize {
    100
}

/// Argon2id KDF parameters (spec §3.7).
///
/// `argon2_version` is the raw protocol byte — `0x13` is the only
/// value the spec permits today.
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct KdfConfig {
    /// Memory cost in KiB. Spec §3.7.2 floor = 19_456 (RFC 9106 minimum).
    pub memory_kb: u32,
    /// Iteration count. Spec §3.7.2 floor = 2.
    pub time: u32,
    /// Lanes. Spec §3.7.2 floor = 1.
    pub parallelism: u32,
    /// Argon2 protocol version byte. Must be `0x13`.
    pub argon2_version: u8,
}

/// One listener (TCP, WebSocket, QUIC, or local IPC) the server should expose.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListenerConfig {
    /// Wire protocol: native TCP, WebSocket, QUIC, or local IPC.
    pub kind: ListenerKind,
    /// Socket address, e.g. `0.0.0.0:7331` or `127.0.0.1:7334`. Validated
    /// at [`Config::validate`] time, not at deserialization.
    pub addr: String,
    /// TLS is configured by the HTTP policy; TCP/WebSocket use the profile.
    #[serde(default)]
    pub profile: Option<ProfileKind>,
    /// HTTP path for `ws` listeners. Required for `ws`, ignored for `tcp`.
    #[serde(default)]
    pub path: Option<String>,
    /// Per-listener override of the default KDF parameters. Used to give
    /// browser endpoints a softer floor (cf. `docs/dev-artifacts/roadmap/BROWSER_WASM_PLAN.md`).
    #[serde(default)]
    #[serde(deserialize_with = "sections::kdf_override")]
    pub kdf_override: Option<KdfConfig>,
    /// Origin header allowlist. REQUIRED for browser endpoints (`ws` +
    /// `tls_no_export`); ignored otherwise.
    #[serde(default)]
    pub browser_origin_allowlist: Vec<String>,
    /// Canonical lowercase `host:port` that clients dial, bound into key
    /// login. Unset: a loopback listener answers to its address and to
    /// `localhost` with the same port, local IPC to `addr`; elsewhere key
    /// login is refused.
    #[serde(default)]
    pub authority: Option<String>,
}

impl ListenerConfig {
    /// The authorities key login accepts on this listener; empty refuses it.
    /// `bound` is the address the socket got (`None` for local IPC).
    pub fn key_login_authorities(&self, bound: Option<SocketAddr>) -> Vec<String> {
        if let Some(authority) = &self.authority {
            return vec![authority.clone()];
        }
        if self.kind == ListenerKind::Unix {
            return vec![self.addr.clone()];
        }
        match bound {
            Some(addr) if addr.ip().to_canonical().is_loopback() => {
                vec![addr.to_string(), format!("localhost:{}", addr.port())]
            }
            _ => Vec::new(),
        }
    }
}

/// Listener wire protocol.
#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ListenerKind {
    /// Native TCP (with or without TLS depending on profile).
    Tcp,
    /// WebSocket-over-TLS (`wss://`).
    Ws,
    /// QUIC v1 over UDP (spec TRANSPORT_QUIC.md). Always encrypted.
    Quic,
    /// Local IPC — Unix domain socket (POSIX) or Windows Named Pipe,
    /// behind `shamir-transport-ipc`'s unified `IpcListener` (spec
    /// TRANSPORT_UNIX.md). `addr` is a filesystem path (Unix) or pipe name
    /// (Windows), NOT a `SocketAddr` — see `Config::validate` and
    /// `server_launcher/launch.rs`'s listener-spawn loop, both of which branch on
    /// `kind` before attempting a `SocketAddr` parse. Always
    /// `profile: plain` (`binding_mode = 0x00`) — there is no TLS
    /// distinction for local IPC (TRANSPORT_UNIX.md §5: OS-level
    /// permissions/DACL are the access boundary instead).
    Unix,
}

/// Listener security profile / `binding_mode` selector.
#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ProfileKind {
    /// TLS 1.3 with channel binding via TLS exporter (`binding_mode = 0x01`).
    /// Default profile. Allowed on any address.
    TlsExporter,
    /// TLS 1.3 without exporter (`binding_mode = 0x02`). Used for browser
    /// WebSocket endpoints where the JS environment can't access the
    /// exporter.
    TlsNoExport,
    /// Plain TCP (`binding_mode = 0x00`). Loopback-only — refused on any
    /// non-loopback address by [`Config::validate`].
    Plain,
}

/// Listener kind/profile pairs implemented by the launcher.
pub(crate) const SUPPORTED_LISTENER_PAIRS: &[(ListenerKind, ProfileKind)] = &[
    (ListenerKind::Tcp, ProfileKind::TlsExporter),
    (ListenerKind::Tcp, ProfileKind::Plain),
    (ListenerKind::Ws, ProfileKind::TlsExporter),
    (ListenerKind::Ws, ProfileKind::TlsNoExport),
    (ListenerKind::Quic, ProfileKind::TlsExporter),
    (ListenerKind::Quic, ProfileKind::TlsNoExport),
    (ListenerKind::Unix, ProfileKind::Plain),
];

pub(crate) const fn listener_kind_name(kind: ListenerKind) -> &'static str {
    match kind {
        ListenerKind::Tcp => "tcp",
        ListenerKind::Ws => "ws",
        ListenerKind::Quic => "quic",
        ListenerKind::Unix => "unix",
    }
}

pub(crate) const fn profile_kind_name(profile: ProfileKind) -> &'static str {
    match profile {
        ProfileKind::TlsExporter => "tls_exporter",
        ProfileKind::TlsNoExport => "tls_no_export",
        ProfileKind::Plain => "plain",
    }
}

pub(crate) fn listener_pair_supported(kind: ListenerKind, profile: ProfileKind) -> bool {
    SUPPORTED_LISTENER_PAIRS.contains(&(kind, profile))
}

pub(crate) fn allowed_listener_profiles(kind: ListenerKind) -> String {
    SUPPORTED_LISTENER_PAIRS
        .iter()
        .filter_map(|(supported_kind, profile)| {
            (*supported_kind == kind).then_some(profile_kind_name(*profile))
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// TLS server material. Both files MUST be PEM. If either path does not
/// exist on first start, the server generates a self-signed pair and
/// writes them (handled by the boot path, not this module).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TlsConfig {
    /// Path to the X.509 server certificate (PEM).
    pub cert_path: PathBuf,
    /// Path to the matching private key (PEM, PKCS#8 or SEC1).
    pub key_path: PathBuf,
}

fn default_argon2_max() -> u32 {
    6
}

fn default_auth_init_rate_per_second() -> u32 {
    10
}

// Spec §3.7.2 KDF floors.
const KDF_MIN_MEMORY_KB: u32 = 19_456;
const KDF_MIN_TIME: u32 = 2;
const KDF_MIN_PARALLELISM: u32 = 1;
const KDF_REQUIRED_VERSION: u8 = 0x13;

const ARGON2_MAX_PERMITS_FLOOR: u32 = 1;
const ARGON2_MAX_PERMITS_CEIL: u32 = 1024;

impl Config {
    /// Load and parse a `.ktav` config file. Does NOT validate semantics;
    /// call [`Config::validate`] separately for that.
    pub fn from_file(path: &Path) -> Result<Self, ConfigError> {
        // ktav::from_file returns its own error type (which itself wraps
        // io::Error in some variants). We flatten it to a string so callers
        // get a single `Parse` variant; that keeps `ConfigError::Io`
        // reserved for io we surface ourselves later (e.g. dir creation).
        ktav::from_file::<Self, _>(path).map_err(|e| {
            let text = e.to_string();
            if text.contains("unknown field") && !text.contains("section `") {
                ConfigError::Parse(format!("top level: {text}"))
            } else {
                ConfigError::Parse(text)
            }
        })
    }

    /// [`Self::validate`] plus what only a server start refuses: the
    /// launch-time filesystem preflight of the backup destination (privacy and lexical disjointness from `data_dir`,
    /// [`BackupScheduleConfig::check_launch`]). Only the server launch calls
    /// it, before it creates any directory, so an invalid schedule refuses the
    /// launch with the same error as before the preflight moved out of
    /// [`Self::validate`].
    pub fn validate_for_launch(&self) -> Result<(), ConfigError> {
        if let Some(backup) = &self.backup {
            backup.check_launch(&self.data_dir)?;
        }
        self.validate()?;
        Ok(())
    }

    /// Sanity-check a parsed [`Config`]. Returns
    /// [`ConfigError::Validation`] with a human-readable message at the
    /// first violation; callers can surface that as a startup error.
    /// `backup.destination` is checked for syntax only here; its existence,
    /// privacy and disjointness from `data_dir` are checked when the server
    /// launches ([`Self::validate_for_launch`], then
    /// [`BackupScheduleConfig::resolve`]), so offline subcommands such as
    /// `restore --from` do not depend on the backup mount.
    pub fn validate(&self) -> Result<(), ConfigError> {
        if let Some(backup) = &self.backup {
            backup.validate()?;
        }
        self.durability.resolve_policy()?;
        self.transactions.validate()?;
        validate_observability(&self.observability)?;
        // KDF: defaults first, then any per-listener override.
        validate_kdf(&self.kdf_defaults)
            .map_err(|m| ConfigError::Validation(format!("kdf_defaults: {m}")))?;

        // Argon2 concurrency cap.
        if !(ARGON2_MAX_PERMITS_FLOOR..=ARGON2_MAX_PERMITS_CEIL)
            .contains(&self.argon2_concurrent_max)
        {
            return Err(ConfigError::Validation(format!(
                "argon2_concurrent_max must be in 1..=1024 (got {})",
                self.argon2_concurrent_max
            )));
        }

        // Auth-init rate limit.
        if !(1..=100_000).contains(&self.security.auth_init_rate_per_second) {
            return Err(ConfigError::Validation(format!(
                "security.auth_init_rate_per_second must be in 1..=100_000 (got {})",
                self.security.auth_init_rate_per_second
            )));
        }

        // Zero would cut every login or fail every transaction.
        if self.security.connection.auth_init_timeout_ms == 0 {
            return Err(ConfigError::Validation(
                "security.connection.auth_init_timeout_ms must be >= 1".into(),
            ));
        }
        if self.security.tx.max_tx_bytes == 0 {
            return Err(ConfigError::Validation(
                "security.tx.max_tx_bytes must be >= 1".into(),
            ));
        }

        if self.logging.flush_interval_ms == 0 {
            return Err(ConfigError::Validation(
                "logging.flush_interval_ms must be >= 1".into(),
            ));
        }

        // `logging::init_for` parses this via `LevelFilter::from_str`, which silently falls back to
        // INFO on garbage — reject typos here instead of silently changing verbosity.
        let lvl = self.logging.level.to_ascii_lowercase();
        if !matches!(
            lvl.as_str(),
            "trace" | "debug" | "info" | "warn" | "error" | "off"
        ) {
            return Err(ConfigError::Validation(format!(
                "logging.level: invalid level {:?} — valid: trace|debug|info|warn|error|off (case-insensitive)",
                self.logging.level
            )));
        }

        let limits = &self.security.query_limits;
        // Compare like-typed values without narrowing numeric conversions.
        macro_rules! validate_query_limit {
            ($field:ident, $ceiling:ident, $minimum:expr) => {
                if !($minimum..=BatchLimits::CEILING.$ceiling).contains(&limits.$field) {
                    return Err(ConfigError::Validation(format!(
                        "security.query_limits.{} must be in {}..={} (got {})",
                        stringify!($field),
                        $minimum,
                        BatchLimits::CEILING.$ceiling,
                        limits.$field,
                    )));
                }
            };
        }
        validate_query_limit!(max_result_size_bytes, max_result_size, 1);
        validate_query_limit!(max_execution_time_secs, max_execution_time_secs, 1);
        validate_query_limit!(max_queries_per_batch, max_queries, 1);
        validate_query_limit!(max_nesting_depth, max_nesting_depth, 0);
        validate_query_limit!(max_dependency_depth, max_dependency_depth, 0);
        validate_query_limit!(max_iterations, max_iterations, 1);
        validate_query_limit!(max_total_queries, max_total_queries, 1);
        validate_query_limit!(max_total_work, max_total_work, 1);
        validate_query_limit!(max_page_size, max_page_size, 1);
        validate_query_limit!(max_offset, max_offset, 0);

        // RI-15: the global in-flight response-byte budget, if set, must
        // leave room for TWO max-size batch responses (#2617): one
        // session's reply may legally hold a full `max_result_size_bytes`
        // (its half of the budget), and the other half must still admit a
        // competing request's reservation — otherwise the first reply
        // starves everyone else for the budget's whole lifetime.
        // The division form avoids overflow at huge byte values.
        if let Some(max_inflight) = self.security.query_limits.max_inflight_response_bytes {
            let max_result = self.security.query_limits.max_result_size_bytes;
            if max_inflight / 2 < max_result {
                return Err(ConfigError::Validation(format!(
                    "security.query_limits.max_inflight_response_bytes ({max_inflight}) must be at least twice max_result_size_bytes ({max_result}) — one session's reply may hold a full max-size response, and the other half of the budget must still admit a competing request"
                )));
            }
        }

        // R4b-1 follow-up: zero here would strand every request of that
        // session (see `QueryLimitsConfig::max_in_flight_requests_per_session`'s
        // doc comment).
        if self
            .security
            .query_limits
            .max_in_flight_requests_per_session
            == 0
        {
            return Err(ConfigError::Validation(
                "security.query_limits.max_in_flight_requests_per_session must be >= 1".into(),
            ));
        }

        // CR-A3: a zero cap would make every cursor unusable (every
        // CreateCursor/FetchNext request would be rejected outright — see
        // `CursorLimitsConfig::max_cursor_page_size`'s doc comment).
        if self.security.cursors.max_cursor_page_size == 0 {
            return Err(ConfigError::Validation(
                "security.cursors.max_cursor_page_size must be >= 1".into(),
            ));
        }

        // CR-C1 (#776): unlike `max_cursor_page_size` above, zero is not a
        // legitimate value for either of these two fields — there is no
        // sensible "0 means unlimited/disabled" reading for either, and both
        // read as accidental misconfiguration rather than deliberate intent:
        // - `idle_timeout_secs == 0` would evict every cursor almost
        //   immediately (the reaper sweeps every `DEFAULT_CURSOR_REAPER_INTERVAL`,
        //   currently 5s, so a cursor would rarely if ever survive to see a
        //   second `FetchNext`) — indistinguishable from the operator
        //   wanting the cursor feature to work at all.
        // - `max_cursors_per_session == 0` would make `CreateCursor` always
        //   fail with `cursor_limit_exceeded` (the CAS loop in
        //   `CursorRegistry::register` rejects the very first cursor, since
        //   `0 >= 0`), silently disabling the whole feature rather than
        //   expressing a deliberate killswitch (an operator who wants that
        //   should reach for a real feature flag / ACL denial, not an
        //   overloaded zero).
        // Both reject at config-load time rather than surfacing as a
        // confusing runtime error on the very first cursor request.
        if self.security.cursors.idle_timeout_secs == 0 {
            return Err(ConfigError::Validation(
                "security.cursors.idle_timeout_secs must be >= 1 (a zero idle timeout would evict every cursor almost immediately, disabling the feature outright)"
                    .into(),
            ));
        }
        if self.security.cursors.max_lifetime_secs == 0 {
            return Err(ConfigError::Validation(
                "security.cursors.max_lifetime_secs must be >= 1".into(),
            ));
        }
        if self.security.cursors.max_cursors_per_session == 0 {
            return Err(ConfigError::Validation(
                "security.cursors.max_cursors_per_session must be >= 1 (zero would make every \
                 CreateCursor fail with cursor_limit_exceeded, silently disabling the feature)"
                    .into(),
            ));
        }

        if self.listeners.is_empty() {
            return Err(ConfigError::Validation(
                "at least one listener is required".into(),
            ));
        }

        for (idx, l) in self.listeners.iter().enumerate() {
            validate_listener(idx, l)?;
            if let Some(kdf) = &l.kdf_override {
                validate_kdf(kdf).map_err(|m| {
                    ConfigError::Validation(format!("listeners[{idx}].kdf_override: {m}"))
                })?;
            }
        }

        if let Some(rest) = &self.security.rest_listener {
            validate_rest_listener(rest)?;
        }
        jack_listener::validate(&self.security.jack_listener)?;

        Ok(())
    }
}

/// The address and the opt-in that the observability bind checks at boot.
fn validate_observability(config: &ObservabilityConfig) -> Result<(), ConfigError> {
    if config.addr.is_empty() {
        return Ok(());
    }
    let addr: SocketAddr = config.addr.parse().map_err(|e| {
        ConfigError::Validation(format!(
            "observability.addr `{}` is not a valid socket address: {e}",
            config.addr
        ))
    })?;
    if !addr.ip().is_loopback() && !config.allow_public_metrics {
        return Err(ConfigError::Validation(format!(
            "observability.addr {addr} is not loopback; set \
             observability.allow_public_metrics: true to expose /metrics"
        )));
    }
    Ok(())
}

/// Validate a single [`ListenerConfig`] against its listener-kind invariants.
fn validate_listener(idx: usize, l: &ListenerConfig) -> Result<(), ConfigError> {
    // The same canonical form as the REST listener's authority.
    if let Some(authority) = &l.authority {
        if shamir_transport_http::RestServerConfig::new(authority.clone()).is_err() {
            return Err(ConfigError::Validation(format!(
                "listeners[{idx}].authority must be a canonical lowercase authority (no uppercase, no scheme or path)"
            )));
        }
    }
    if let Some(profile) = l.profile {
        if !listener_pair_supported(l.kind, profile) {
            return Err(ConfigError::Validation(format!(
                "listeners[{idx}] unsupported listener pair: kind={}, profile={}; allowed profiles: {}",
                listener_kind_name(l.kind),
                profile_kind_name(profile),
                allowed_listener_profiles(l.kind)
            )));
        }
    }
    if l.kind == ListenerKind::Unix {
        if l.addr.trim().is_empty() {
            return Err(ConfigError::Validation(format!(
                "listeners[{idx}] kind=unix requires a non-empty `addr`"
            )));
        }
        if l.profile != Some(ProfileKind::Plain) {
            return Err(ConfigError::Validation(format!(
                "listeners[{idx}] kind=unix requires profile=plain; got {:?}",
                l.profile
            )));
        }
        shamir_transport_ipc::validate_endpoint(&l.addr).map_err(|error| {
            ConfigError::Validation(format!("listeners[{idx}].addr violates IPC rules: {error}"))
        })?;
        return Ok(());
    }

    // 2. Parse the address.
    let addr: SocketAddr = l.addr.parse().map_err(|e| {
        ConfigError::Validation(format!(
            "listeners[{idx}].addr `{}` is not a valid socket address: {e}",
            l.addr
        ))
    })?;

    let Some(profile) = l.profile else {
        return Err(ConfigError::Validation(format!(
            "listeners[{idx}] kind={} requires profile",
            listener_kind_name(l.kind)
        )));
    };
    match l.kind {
        ListenerKind::Ws => {
            let path = l.path.as_deref().ok_or_else(|| {
                ConfigError::Validation(format!(
                    "listeners[{idx}] kind=ws requires `path` (e.g. /shamir/v1)"
                ))
            })?;
            if !path.starts_with('/') {
                return Err(ConfigError::Validation(format!(
                    "listeners[{idx}].path `{path}` must start with `/`"
                )));
            }
        }
        ListenerKind::Tcp => {
            // path is ignored for TCP — but we don't reject Some(_), so
            // operators can keep one shared template if they like.
        }
        ListenerKind::Quic => {
            let fixed = shamir_transport_ws::server::BROWSER_WS_PATH;
            if profile == ProfileKind::TlsNoExport && l.path.as_deref().is_some_and(|p| p != fixed)
            {
                return Err(ConfigError::Validation(format!(
                    "listeners[{idx}] kind=quic serves browsers at {fixed} only; remove `path`"
                )));
            }
        }
        ListenerKind::Unix => unreachable!("handled by the early return above"),
    }

    // 4. Plain profile: loopback only.
    if profile == ProfileKind::Plain
        && !shamir_transport_tcp::listener::ListenerProfile::Plain.allows(&addr)
    {
        return Err(ConfigError::Validation(format!(
            "listeners[{idx}] profile=plain requires a loopback address (127.0.0.0/8, ::1, or IPv4-mapped 127.0.0.0/8); got {}",
            addr
        )));
    }
    // 5. Browser endpoint: must have a non-empty Origin allowlist.
    let browser = profile == ProfileKind::TlsNoExport
        && matches!(l.kind, ListenerKind::Ws | ListenerKind::Quic);
    if browser && l.browser_origin_allowlist.is_empty() {
        return Err(ConfigError::Validation(format!(
            "listeners[{idx}] (tls_no_export, browser endpoint) requires non-empty browser_origin_allowlist (spec §9)"
        )));
    }
    if browser || l.kind == ListenerKind::Ws {
        shamir_transport_ws::BrowserOriginPolicy::try_allow(
            l.browser_origin_allowlist.iter().cloned(),
        )
        .map_err(ConfigError::Validation)?;
    }
    Ok(())
}

/// Validate the optional REST listener section. A disabled section
/// imposes nothing.
fn validate_rest_listener(rest: &RestListenerConfig) -> Result<(), ConfigError> {
    if !rest.enabled {
        return Ok(());
    }
    if rest.addr.trim().is_empty() {
        return Err(ConfigError::Validation(
            "security.rest_listener.enabled requires a non-empty `addr`".into(),
        ));
    }
    if let Err(e) = rest.addr.parse::<SocketAddr>() {
        return Err(ConfigError::Validation(format!(
            "security.rest_listener.addr `{}` is not a valid socket address: {e}",
            rest.addr
        )));
    }
    if shamir_transport_http::RestServerConfig::new(rest.authority.clone()).is_err() {
        return Err(ConfigError::Validation(
            "security.rest_listener.authority must be a canonical lowercase authority (no uppercase, no scheme or path)"
                .into(),
        ));
    }
    if !(1..=30_000).contains(&rest.nonce_ttl_ms) {
        return Err(ConfigError::Validation(format!(
            "security.rest_listener.nonce_ttl_ms must be in 1..=30000 (got {})",
            rest.nonce_ttl_ms
        )));
    }
    Ok(())
}

/// Validate a [`KdfConfig`] against the spec §3.7.2 floor. Returns the
/// raw failure reason (no listener-prefix) so callers can wrap it with
/// the right context.
fn validate_kdf(kdf: &KdfConfig) -> Result<(), String> {
    if kdf.memory_kb < KDF_MIN_MEMORY_KB {
        return Err(format!(
            "kdf memory_kb must be >= {KDF_MIN_MEMORY_KB} (got {})",
            kdf.memory_kb
        ));
    }
    if kdf.time < KDF_MIN_TIME {
        return Err(format!(
            "kdf time must be >= {KDF_MIN_TIME} (got {})",
            kdf.time
        ));
    }
    if kdf.parallelism < KDF_MIN_PARALLELISM {
        return Err(format!(
            "kdf parallelism must be >= {KDF_MIN_PARALLELISM} (got {})",
            kdf.parallelism
        ));
    }
    for (name, value, max) in [
        ("memory_kb", kdf.memory_kb, KDF_MAX_MEMORY_KB),
        ("time", kdf.time, KDF_MAX_TIME),
        ("parallelism", kdf.parallelism, KDF_MAX_PARALLEL),
    ] {
        if value > max {
            return Err(format!(
                "kdf {name} must be <= {max}: clients refuse more, so nobody could log in \
                 (got {value})"
            ));
        }
    }
    if kdf.argon2_version != KDF_REQUIRED_VERSION {
        return Err(format!(
            "kdf argon2_version must be 0x{KDF_REQUIRED_VERSION:02x} (got 0x{:02x})",
            kdf.argon2_version
        ));
    }
    Ok(())
}
