//! Private helpers shared by `ServerLauncher::launch` and the per-transport
//! accept loops: listener-path dispatch, connection-context construction,
//! and the bootstrap/identity logging + derivation utilities.

use std::net::SocketAddr;
#[cfg(unix)]
use std::os::unix::ffi::OsStrExt;
#[cfg(windows)]
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use shamir_connect::common::crypto::sha256;
use shamir_connect::common::kdf_params::KdfParams;
use shamir_connect::common::time::UnixNanos;
use shamir_connect::common::types::{BindingMode, TransportKind};
use shamir_connect::server::argon2_semaphore::Argon2Semaphore;
use shamir_connect::server::audit_chain::AuditChainWriter;
use shamir_connect::server::config::ServerSecrets;
use shamir_connect::server::session::SessionStore;

use shamir_transport_ws::browser::BrowserOriginPolicy;

use shamir_db::access::Actor;
use shamir_db::ShamirDb;
use shamir_sync::DictionaryProvider;

use crate::config::{Config, ResolvedSchedule};
use crate::connection::{ConnTasks, ConnectionContext};
use crate::db_handler::{DictionarySnapshotService, DICTIONARY_FRAME_BUDGET};
use crate::server::boot_error::BootError;
use crate::server_meta::ServerMetaStore;
use crate::sync::durability::backup::provision_snapshot_lease;
use crate::user_directory::FjallUserDirectory;

use crate::bootstrap::BootstrapOutcome;
use crate::byte_budget::ByteBudget;
use crate::observability::{
    spawn_on_listener, spawn_with_byte_budget, BootProbe, ObservabilityError, ObservabilityHandle,
    ObservabilityState,
};

/// Bridge the production snapshot reader onto the shamir-sync-owned
/// `DictionaryProvider` seam (delivery §5) — the inherent
/// `DictionarySnapshotService::snapshots_for` is what the body calls
/// (inherent methods win over the trait method at the call site).
#[async_trait::async_trait]
impl DictionaryProvider for DictionarySnapshotService {
    async fn snapshots_for(
        &self,
        actor: &Actor,
        frame_budget_bytes: usize,
    ) -> Vec<shamir_connect::common::wire::RepoDictionarySnapshot> {
        self.snapshots_for(actor, frame_budget_bytes).await
    }
}

pub(super) fn resolve_backup(
    config: &Config,
) -> Result<Option<(ResolvedSchedule, PathBuf)>, BootError> {
    let Some(backup) = &config.backup else {
        return Ok(None);
    };
    let source = config.data_dir.canonicalize()?;
    let resolved = backup.resolve(&source)?;
    // R2d-FIX-C: the destination is canonical and verified private after
    // `resolve`, so provision the reserved snapshot-lease marker now, before
    // retention can ever consider a deletion. Best-effort: a transient
    // provisioning failure must not fail server startup (and `resolve`
    // already made the privacy of the root a hard boot requirement). READERS
    // never create the marker (an absent marker means an unmanaged export,
    // read lock-free): only the scheduler provisions it — here, and again
    // before publishing every scheduled copy. Retention does NOT
    // repair-and-continue any more: a provisioning failure fails the pass
    // closed and counts as a retention failure (registry runner), so this
    // warning is best-effort boot pre-provisioning only.
    //
    // DOCUMENTED WINDOW (by design): a reader that started on this root
    // while the marker was ABSENT is unleased for its WHOLE read, and this
    // provisioning (first startup or marker repair) can make its in-flight
    // copy deletion-eligible. Finish or postpone manual verify/restore
    // before the first startup or repair; after the first successful
    // scheduled pass the guarantee holds for later readers that hold the
    // lease while the marker remains.
    if let Err(error) = provision_snapshot_lease(&resolved.destination) {
        tracing::warn!(
            root = %resolved.destination.display(),
            %error,
            "could not pre-provision the snapshot lease marker at boot; \
             the scheduler provisions it before publishing each copy, and \
             retention fails its pass until it exists"
        );
    }
    Ok(Some((resolved, source)))
}

pub(super) fn bind_backup_owner(
    backup: Option<(ResolvedSchedule, PathBuf)>,
    meta: &ServerMetaStore,
) -> Result<Option<(ResolvedSchedule, String)>, BootError> {
    backup
        .map(|(resolved, source)| backup_owner(meta, &source).map(|owner| (resolved, owner)))
        .transpose()
}

/// Separate copied/relocated stores without binding retention to a rotating key.
fn backup_owner(meta: &ServerMetaStore, source: &Path) -> Result<String, BootError> {
    let id = meta
        .backup_owner_id()
        .map_err(|error| BootError::ServerMeta(error.to_string()))?;
    let mut binding = b"shamir-backup-owner-v1\0".to_vec();
    binding.extend_from_slice(&id);
    #[cfg(unix)]
    binding.extend_from_slice(source.as_os_str().as_bytes());
    #[cfg(windows)]
    binding.extend(source.as_os_str().encode_wide().flat_map(u16::to_le_bytes));
    Ok(hex::encode(sha256(&binding)))
}

/// Read the boot clock without substituting a timestamp on failure.
pub(super) fn boot_now_ns() -> Result<u64, BootError> {
    Ok(UnixNanos::try_now()
        .map_err(|e| BootError::ServerMeta(e.to_string()))?
        .as_u64())
}

/// Per-listener loop dispatch — picked at config-validation time, used at
/// boot to decide which `accept_loop_*` to spawn.
pub(super) enum AcceptPath {
    /// `kind=tcp + profile=tls_exporter`: native binding_mode 0x01.
    TcpTlsExporter,
    /// `kind=tcp + profile=plain`: no TLS, binding_mode 0x00. Config
    /// validation (`Config::validate`) already restricts this to loopback
    /// addresses; `bind_tcp`'s own `ListenerProfile::Plain` policy check is
    /// a second, defense-in-depth enforcement of the same rule at bind time.
    TcpPlain,
    /// `kind=ws + profile=tls_exporter`: native WSS, binding_mode 0x01.
    WsNative,
    /// `kind=quic + profile=tls_exporter`: QUIC, binding_mode 0x01.
    QuicTlsExporter,
    /// `kind=quic + profile=tls_no_export`: WebTransport for browsers,
    /// binding_mode 0x02 with mandatory Origin allowlist.
    WebTransport(BrowserOriginPolicy),
    /// `kind=ws + profile=tls_no_export`: browser WSS, binding_mode 0x02
    /// with mandatory Origin allowlist.
    WsBrowser(BrowserOriginPolicy),
}

/// Build a `BrowserOriginPolicy` from the listener's `browser_origin_allowlist`.
/// Empty allowlist is rejected at config validation, so by the time we get
/// here we always have at least one origin.
pub(super) fn browser_origin_policy_from(
    allowlist: &[String],
) -> Result<BrowserOriginPolicy, BootError> {
    if allowlist.is_empty() {
        return Err(BootError::Bind(
            "browser_origin_allowlist must not be empty for tls_no_export listeners".into(),
        ));
    }
    BrowserOriginPolicy::try_allow(allowlist.iter().cloned()).map_err(BootError::Bind)
}

/// Build a per-listener `ConnectionContext` from the shared identity state.
#[allow(clippy::too_many_arguments)]
pub(super) fn build_ctx(
    identity: &Arc<shamir_connect::server::rotation::ServerIdentityState>,
    secrets: &Arc<ServerSecrets>,
    kdf: KdfParams,
    session_store: &Arc<SessionStore>,
    user_dir: &Arc<FjallUserDirectory>,
    lockout: Arc<dyn shamir_connect::server::lockout::LockoutStore>,
    rate_limit: Arc<dyn shamir_connect::server::rate_limit::RateLimiter>,
    argon2_sem: &Arc<Argon2Semaphore>,
    audit_writer: &Arc<AuditChainWriter>,
    session: crate::connection::SessionSettings,
    handler: &Arc<dyn shamir_connect::server::dispatch::RequestHandler>,
    binding_mode: BindingMode,
    transport_kind: TransportKind,
    kdf_override: Option<KdfParams>,
    auth_init_timeout: Duration,
    meta: &Arc<ServerMetaStore>,
    db: &Arc<ShamirDb>,
    response_budget: &ByteBudget,
    tasks: ConnTasks,
) -> Arc<ConnectionContext> {
    let max_in_flight = shamir_tunables::instance_defaults::CONN_MAX_IN_FLIGHT;
    let idle_timeout = shamir_tunables::instance_defaults::CONN_IDLE_TIMEOUT;
    // Dictionary delivery at authorization (field-id-dictionary-delivery §5):
    // every listener context carries the production snapshot reader bound by
    // the post-auth frame minus the grant envelope. The trait is not
    // named here — coercion into the ConnectionContext field type applies.
    let dictionary_provider = DictionarySnapshotService::new(db.clone());
    let mut ctx = ConnectionContext::new(
        identity.clone(),
        secrets.clone(),
        kdf,
        session_store.clone(),
        user_dir.clone(),
        lockout,
        rate_limit,
        argon2_sem.clone(),
        audit_writer.clone(),
        session,
        handler.clone(),
        binding_mode,
        transport_kind,
        kdf_override,
        auth_init_timeout,
        idle_timeout,
        max_in_flight,
        meta.clone(),
        Some(Arc::new(dictionary_provider)),
        DICTIONARY_FRAME_BUDGET,
        tasks,
    );
    // The context comes back as a fresh `Arc` with refcount 1, so the
    // install cannot race another holder.
    Arc::get_mut(&mut ctx)
        .expect("a fresh context holds the only reference")
        .response_budget = response_budget.clone();
    ctx
}

/// Run one connection task until it ends or the server shuts down. Dropping the
/// connection future releases its limiter guards and every store reference
/// reachable through its handler context, which is what lets
/// `ServerHandle::shutdown` return with the stores released.
/// Post-handshake teardown is shielded by request_loop's own shutdown branch.
pub(super) async fn run_until_cancelled<F: std::future::Future<Output = ()>>(
    shutdown: tokio_util::sync::CancellationToken,
    connection: F,
) {
    tokio::select! {
        biased;
        _ = shutdown.cancelled() => {}
        _ = connection => {}
    }
}

/// Loopback placeholder `peer_addr` for local-IPC connections — a Unix
/// socket / Named Pipe has no real peer IP, but `handle_connection` keys
/// its per-subnet rate-limit / lockout state off `peer_addr.ip()`.
/// Consequence (accepted for this transport): every simultaneous local-IPC
/// connection shares ONE per-IP `ConnLimiter`/`PerIpLimiter` bucket rather
/// than getting per-peer isolation — reasonable given they are inherently
/// same-host and already gated by the OS-level access boundary (spec
/// TRANSPORT_UNIX.md §5), not something that needs per-peer distinction.
pub(super) const IPC_PEER_ADDR: SocketAddr =
    SocketAddr::new(std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST), 0);

/// How often the follower supervisor re-reads the subscription catalogue and
/// converges its running loops. Event-driven convergence is future work (see
/// the TODO at the tick spawn site); until then this bounds the staleness of
/// a subscription change to at most one interval.
pub(super) const REPL_RECONCILE_INTERVAL: Duration = Duration::from_secs(10);

/// Derive a stable-enough follower `node_id` when none is configured: the
/// machine hostname (from `COMPUTERNAME` on Windows / `HOSTNAME` elsewhere),
/// falling back to a boot-nanos-derived id. Advertised in `ReplHello` (§5.2).
///
/// No new dependency is pulled for hostname resolution — the env var is the
/// portable minimal path; a config `node_id` is the recommended production
/// setting anyway (this is only the unconfigured fallback).
pub(super) fn default_node_id() -> String {
    std::env::var("COMPUTERNAME")
        .ok()
        .or_else(|| std::env::var("HOSTNAME").ok())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            let nanos = UnixNanos::now().as_u64();
            format!("follower-{nanos:016x}")
        })
}

pub(super) fn kdf_from_config(c: &crate::config::KdfConfig) -> KdfParams {
    KdfParams {
        memory_kb: c.memory_kb,
        time: c.time,
        parallelism: c.parallelism,
        argon2_version: c.argon2_version,
    }
}

pub(super) fn log_bootstrap_outcome(name: &str, outcome: &BootstrapOutcome) {
    match outcome {
        BootstrapOutcome::AlreadyExists => {
            tracing::debug!(user = %name, "bootstrap: user already exists");
        }
        BootstrapOutcome::NoSuperuser {
            existing_name,
            login_form,
        } => {
            if *login_form {
                tracing::warn!(
                    user = %name,
                    existing_user = %existing_name,
                    "bootstrap: no account was created because this user exists, but is not a \
                     superuser and no superuser exists. Start once with --bootstrap-user and \
                     a different name, then drop this half-created account or give it a new \
                     password before promoting it with `user superuser NAME on`."
                );
            } else {
                tracing::warn!(
                    user = %name,
                    existing_user = %existing_name,
                    "bootstrap: no account was created because an existing user has a stored \
                     name that login cannot use. It was left untouched; choose a different \
                     bootstrap name and recover or promote a login-form account."
                );
            }
        }
        BootstrapOutcome::DisabledNameExists { existing_name } => {
            tracing::warn!(
                user = %name,
                imported_user = %existing_name,
                "bootstrap: no account was created because this name belongs to a disabled \
                 imported identity. It cannot log in or be promoted; choose another name. The \
                 listed disabled imports are not usable administrators."
            );
        }
        BootstrapOutcome::SuperuserExists {
            names,
            disabled_names,
            non_login_names,
        } => {
            tracing::warn!(
                user = %name,
                superusers = %names.join(", "),
                disabled_imports = %disabled_names.join(", "),
                non_login_superusers = %non_login_names.join(", "),
                "bootstrap: no account was created; existing superusers and disabled imports are \
                 listed by name for operator review. A legacy superuser with a stored name \
                 outside login form cannot log in or be recovered; recovery does not rename \
                 accounts, and bootstrap cannot repair or silence it. Use a login-form account \
                 for promotion or recovery."
            );
        }
        BootstrapOutcome::Created { token: None, .. } => {
            tracing::warn!(
                user = %name,
                "bootstrap: superuser created with operator-supplied password",
            );
        }
        BootstrapOutcome::Created {
            token: Some(_tok),
            token_path,
        } => {
            // SECURITY (M-tier audit M4): only log the *path* to the
            // token file, never the token itself. Logged tokens persist
            // in journald / k8s log aggregation indefinitely; the file
            // is permission-protected (0o600 on Unix) and is the
            // legitimate retrieval channel. Once the operator changes
            // the password, the file should be deleted so this branch
            // never fires again (Created only happens once).
            tracing::warn!(
                user = %name,
                token_path = ?token_path,
                "bootstrap: superuser created with one-time token — \
                 READ THE TOKEN FROM THE FILE, LOG IN, CHANGE PASSWORD, \
                 THEN DELETE THE TOKEN FILE",
            );
        }
    }
    // Suppress dead-code in non-tracing builds (defensive).
    let _ = ServerSecrets {
        server_secret: [0u8; 32],
        lockout_secret: [0u8; 32],
    };
}

/// Boot-owned step: idempotently ensure the `default` database exists and
/// return its live instance.
///
/// On the first boot this runs `create_db_as_checked`, whose catalogue
/// persist failure PROPAGATES (RV-DB-6540DC7B: boot must not continue with
/// a `default` db whose durable row failed to save — the checked creation
/// persists BEFORE publishing the live registration, so a failed call
/// leaves no false-success live default either). On every subsequent boot
/// `ShamirDb::init` already loaded `default` from the system store and the
/// existing instance is returned untouched.
pub(super) async fn ensure_default_database(
    shamir: &Arc<ShamirDb>,
) -> Result<shamir_db::engine::db_instance::db_instance::DbInstance, BootError> {
    if !shamir.has_db("default") {
        shamir
            .create_db_as_checked("default", Actor::System)
            .await
            .map_err(|e| BootError::ShamirDbInit(format!("create_db default: {e}")))?;
    }
    // Cannot miss after the branch above: create_db_as_checked registers
    // the instance before returning Ok, and has_db(true) implies a live
    // registration.
    shamir
        .get_db("default")
        .ok_or_else(|| BootError::ShamirDbInit("default db missing after ensure".into()))
}

/// The observability server, over the boot probe's socket if there is one.
pub(super) async fn spawn_observability(
    probe_socket: Option<&std::net::TcpListener>,
    addr: std::net::SocketAddr,
    state: Arc<ObservabilityState>,
    install_recorder: bool,
    byte_budget: Option<ByteBudget>,
    shamir: Option<Arc<ShamirDb>>,
    allow_public_metrics: bool,
) -> Result<ObservabilityHandle, ObservabilityError> {
    match probe_socket {
        Some(socket) => {
            spawn_on_listener(
                socket,
                state,
                install_recorder,
                byte_budget,
                shamir,
                allow_public_metrics,
            )
            .await
        }
        None => {
            spawn_with_byte_budget(
                addr,
                state,
                install_recorder,
                byte_budget,
                shamir,
                allow_public_metrics,
            )
            .await
        }
    }
}

/// Answer `/healthz` while the stores recover. Best effort: a taken address
/// is reported by the real bind at the end of the boot.
pub(super) async fn start_boot_probe(addr: &str) -> Option<BootProbe> {
    let addr: std::net::SocketAddr = addr.parse().ok()?;
    // An ephemeral port is one nobody can ask.
    if addr.port() == 0 {
        return None;
    }
    match BootProbe::spawn(addr).await {
        Ok(probe) => Some(probe),
        Err(e) => {
            tracing::warn!(error = %e, "boot probe could not bind");
            None
        }
    }
}
