//! Durable server-meta storage (spec IMPLEMENTATION_GUIDE §1.2 NORMATIVE).
//!
//! Holds the per-server long-lived state:
//! - `server_secret` (anti-enumeration HKDF IKM, rotated)
//! - `lockout_secret` (separate; replaced only with a stolen identity key)
//! - `audit_chain_key` (with `previous` for rotation overlap)
//! - `ticket_key` (with optional previous + `rotated_at_ns`)
//! - Ed25519 server identity seed (current + optional previous + version)
//! - Bootstrap state (`bootstrap_token_hash`, `superuser_ever_existed`)
//! - Audit checkpoint (`last_audit_seq`, `last_audit_hmac`)
//! - Lockout snapshot (periodic dump of in-memory failure/lockout tables;
//!   read on startup to rehydrate, written every 60s by a background task —
//!   see `server::launch`)
//! - Install / boot timestamps
//! - Backup staleness evidence, restart-independent: the last successful
//!   online-backup copy stamp and the schedule's FIRST arming stamp (one row
//!   each, epoch seconds; feeds `shamir_backup_last_success_timestamp_seconds`)
//!
//! Layout: ONE fjall keyspace `server_meta_v1` mapping `&str` (key name) →
//! `&[u8]` (msgpack-encoded value). Each setter performs an atomic write
//! followed by `db.persist(PersistMode::SyncAll)` so the journal is fsync'd
//! before the call returns (spec IMPL §1.3 / §6.2 NORMATIVE).
//!
//! ## Atomicity
//!
//! fjall has no nested ACID transactions. Read-modify-write setters
//! (rotation, bootstrap consume, etc.) serialise through a single
//! `parking_lot::Mutex` so two concurrent admin ops on the same key
//! cannot lose an update. The mutex covers the entire RMW window plus
//! the fsync — getters are lock-free.

use fjall::{Database, Keyspace, KeyspaceCreateOptions, PersistMode};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use zeroize::Zeroizing;

pub use shamir_sync::meta_port::{BootstrapTokenSnapshot, MetaError};

/// One audit-chain anchor position: `(next_seq, prev_hmac)`.
type AuditPosition = (u64, [u8; 32]);

use crate::audit_appender::{AuditRecoveryError, FjallAuditAppender};
use shamir_connect::common::crypto::{constant_time_eq, try_random_bytes};
use shamir_connect::common::time::UnixNanos;
use shamir_connect::server::bootstrap::BootstrapState;
use shamir_connect::server::config::ServerSecrets;
use shamir_connect::server::lockout::LockoutSnapshot;
use shamir_connect::server::rate_limit::RateLimitSnapshot;
use shamir_connect::server::rotation::ServerIdentityState;

#[cfg(test)]
pub(crate) static CLOCK_OVERRIDE_NS: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

// ---------------------------------------------------------------------------
// Keyspace + key constants
// ---------------------------------------------------------------------------

const META_KEYSPACE: &str = "server_meta_v1";

const KEY_SECRETS: &str = "secrets";
const KEY_AUDIT_CHAIN: &str = "audit_chain";
const KEY_TICKET: &str = "ticket";
const KEY_IDENTITY: &str = "identity";
const KEY_JACK_ANSWER: &str = "jack_answer_v1";
const KEY_BOOTSTRAP: &str = "bootstrap";
const KEY_AUDIT_CHECKPOINT: &str = "audit_checkpoint";
const KEY_TIMES: &str = "times";
/// Periodic dump of `InMemoryLockoutStore` state (spec IMPL §1.3 — failed
/// auth bookkeeping persisted across restarts so an attacker cannot reset
/// brute-force lockout by inducing a restart).
const KEY_LOCKOUT_SNAPSHOT: &str = "lockout_snapshot";
/// Periodic dump of `InMemoryRateLimiter` token buckets.
const KEY_RATELIMIT_SNAPSHOT: &str = "ratelimit_snapshot";
const KEY_BACKUP_OWNER_ID: &str = "backup_owner_id_v1";
/// Durable evidence of the last successful online-backup copy, stored as
/// epoch SECONDS to match the exported `last_success_timestamp_seconds`
/// series. Written at copy success — before retention — so a real success
/// survives a restart. With no success at all the armed-at row below is the
/// restart-independent evidence instead.
const KEY_BACKUP_LAST_SUCCESS_UNIX_SECS: &str = "backup_last_success_unix_secs_v1";
/// Durable FIRST arming of the backup schedule (epoch SECONDS): written once
/// when a schedule is configured, removed when none is, so restarts before the
/// first interval tick keep the original staleness age. A scrape never writes it.
const KEY_BACKUP_ARMED_AT_UNIX_SECS: &str = "backup_armed_at_unix_secs_v1";

// ---------------------------------------------------------------------------
// Persisted blobs (one per logical chunk)
// ---------------------------------------------------------------------------

/// Serde glue: (de)serialize secret byte buffers as `serde_bytes` blobs while
/// holding them in `Zeroizing<Vec<u8>>` so the key material is wiped on drop.
mod serde_zeroizing_bytes {
    use serde::{Deserializer, Serializer};
    use zeroize::Zeroizing;

    pub fn serialize<S: Serializer>(v: &Zeroizing<Vec<u8>>, s: S) -> Result<S::Ok, S::Error> {
        serde_bytes::serialize(v.as_slice(), s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Zeroizing<Vec<u8>>, D::Error> {
        let v: Vec<u8> = serde_bytes::deserialize(d)?;
        Ok(Zeroizing::new(v))
    }

    pub mod opt {
        use serde::{Deserializer, Serializer};
        use zeroize::Zeroizing;

        pub fn serialize<S: Serializer>(
            v: &Option<Zeroizing<Vec<u8>>>,
            s: S,
        ) -> Result<S::Ok, S::Error> {
            match v {
                Some(inner) => s.serialize_some(serde_bytes::Bytes::new(inner.as_slice())),
                None => s.serialize_none(),
            }
        }

        pub fn deserialize<'de, D: Deserializer<'de>>(
            d: D,
        ) -> Result<Option<Zeroizing<Vec<u8>>>, D::Error> {
            let v: Option<Vec<u8>> = serde_bytes::deserialize(d)?;
            Ok(v.map(Zeroizing::new))
        }
    }
}

#[derive(Serialize, Deserialize)]
struct PersistedSecrets {
    #[serde(with = "serde_zeroizing_bytes")]
    server_secret: Zeroizing<Vec<u8>>,
    #[serde(with = "serde_zeroizing_bytes::opt")]
    server_secret_previous: Option<Zeroizing<Vec<u8>>>,
    server_secret_rotated_at_ns: u64,
    #[serde(with = "serde_zeroizing_bytes")]
    lockout_secret: Zeroizing<Vec<u8>>,
}

#[derive(Serialize, Deserialize)]
struct PersistedAuditChain {
    #[serde(with = "serde_zeroizing_bytes")]
    audit_chain_key: Zeroizing<Vec<u8>>,
    #[serde(with = "serde_zeroizing_bytes::opt")]
    audit_chain_key_previous: Option<Zeroizing<Vec<u8>>>,
    audit_chain_key_rotated_at_ns: u64,
}

#[derive(Serialize, Deserialize)]
struct PersistedTicket {
    #[serde(with = "serde_zeroizing_bytes")]
    ticket_key: Zeroizing<Vec<u8>>,
    #[serde(with = "serde_zeroizing_bytes::opt")]
    ticket_key_previous: Option<Zeroizing<Vec<u8>>>,
    ticket_key_rotated_at_ns: u64,
}

#[derive(Serialize, Deserialize)]
struct PersistedIdentity {
    #[serde(with = "serde_zeroizing_bytes")]
    current_seed: Zeroizing<Vec<u8>>,
    #[serde(with = "serde_zeroizing_bytes::opt")]
    previous_seed: Option<Zeroizing<Vec<u8>>>,
    rotation_until_ns: Option<u64>,
    current_version: u64,
}

#[derive(Serialize, Deserialize)]
struct PersistedBootstrap {
    #[serde(with = "serde_zeroizing_bytes::opt")]
    bootstrap_token_hash: Option<Zeroizing<Vec<u8>>>,
    bootstrap_token_expires_at_ns: Option<u64>,
    superuser_ever_existed: bool,
    bootstrap_username: Option<String>,
    bootstrap_token_path: Option<PathBuf>,
}

#[derive(Serialize, Deserialize)]
struct PersistedAuditCheckpoint {
    last_audit_seq: u64,
    #[serde(with = "serde_zeroizing_bytes")]
    last_audit_hmac: Zeroizing<Vec<u8>>,
}

#[derive(Serialize, Deserialize)]
struct PersistedTimes {
    created_at_ns: u64,
    last_started_at_ns: u64,
}

// ---------------------------------------------------------------------------
// ServerMetaStore
// ---------------------------------------------------------------------------

/// Durable server-meta store backed by a single fjall keyspace.
///
/// All mutations fsync (`db.persist(PersistMode::SyncAll)`) before
/// returning, per spec IMPLEMENTATION_GUIDE §1.3 / §6.2 NORMATIVE.
pub struct ServerMetaStore {
    db: Arc<Database>,
    meta: Keyspace,
    /// Serialises read-modify-write setters (rotation, bootstrap consume, ...).
    write_lock: Mutex<()>,
}

impl core::fmt::Debug for ServerMetaStore {
    /// Custom debug — redacts ALL key bytes (spec IMPL §4 NORMATIVE).
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_struct("ServerMetaStore")
            .field("db", &"<fjall::Database>")
            .field("server_secret", &"<REDACTED>")
            .field("lockout_secret", &"<REDACTED>")
            .field("audit_chain_key", &"<REDACTED>")
            .field("ticket_key", &"<REDACTED>")
            .field("ed25519_seed", &"<REDACTED>")
            .field("jack_answer_seed", &"<REDACTED:32>")
            .field("bootstrap_token_hash", &"<REDACTED>")
            .field("last_audit_hmac", &"<REDACTED>")
            .finish()
    }
}
pub(crate) fn validate_jack_answer_for_replace(store: &ServerMetaStore) -> Result<(), MetaError> {
    jack_answer::validate_for_replace(store)
}

#[path = "../boot/config/diagnostics/backup_online/adapter/open_existing.rs"]
mod existing_open;
#[path = "../boot/config/diagnostics/backup_online/adapter/jack_answer.rs"]
mod jack_answer;
pub(crate) use existing_open::open_existing;
#[cfg(test)]
pub(crate) use existing_open::rotate_meta_memtable_for_test;
impl ServerMetaStore {
    /// Open existing store at `path`, or create-and-init with FRESH random
    /// material when the keyspace does not yet exist (or has no data yet).
    pub fn open_or_init(path: impl AsRef<Path>) -> Result<Self, MetaError> {
        let db = Database::builder(path.as_ref()).open()?;
        let meta = db.keyspace(META_KEYSPACE, KeyspaceCreateOptions::default)?;
        let store = Self {
            db: Arc::new(db),
            meta,
            write_lock: Mutex::new(()),
        };

        let needs_init = store.meta.get(KEY_SECRETS.as_bytes())?.is_none();
        if needs_init {
            store.write_initial_state()?;
        } else {
            // Legacy `token_key` rows from API-token servers are IGNORED
            // silently: the row stays on disk but is never opened or read.
            store.touch_last_started_at()?;
        }

        Ok(store)
    }

    /// One-shot durable init.
    fn write_initial_state(&self) -> Result<(), MetaError> {
        let now = UnixNanos::try_now()?.as_u64();

        let mut server_secret = [0u8; 32];
        try_random_bytes(&mut server_secret)?;
        let mut lockout_secret = [0u8; 32];
        try_random_bytes(&mut lockout_secret)?;
        let mut audit_chain_key = [0u8; 32];
        try_random_bytes(&mut audit_chain_key)?;
        let mut ticket_key = [0u8; 32];
        try_random_bytes(&mut ticket_key)?;
        let mut ed25519_seed = [0u8; 32];
        try_random_bytes(&mut ed25519_seed)?;

        let secrets = PersistedSecrets {
            server_secret: Zeroizing::new(server_secret.to_vec()),
            server_secret_previous: None,
            server_secret_rotated_at_ns: now,
            lockout_secret: Zeroizing::new(lockout_secret.to_vec()),
        };
        let audit = PersistedAuditChain {
            audit_chain_key: Zeroizing::new(audit_chain_key.to_vec()),
            audit_chain_key_previous: None,
            audit_chain_key_rotated_at_ns: now,
        };
        let ticket = PersistedTicket {
            ticket_key: Zeroizing::new(ticket_key.to_vec()),
            ticket_key_previous: None,
            ticket_key_rotated_at_ns: now,
        };
        let identity = PersistedIdentity {
            current_seed: Zeroizing::new(ed25519_seed.to_vec()),
            previous_seed: None,
            rotation_until_ns: None,
            current_version: 0,
        };
        let bootstrap = PersistedBootstrap {
            bootstrap_token_hash: None,
            bootstrap_token_expires_at_ns: None,
            superuser_ever_existed: false,
            bootstrap_username: None,
            bootstrap_token_path: None,
        };
        let times = PersistedTimes {
            created_at_ns: now,
            last_started_at_ns: now,
        };

        let _guard = self.write_lock.lock();
        self.put(KEY_SECRETS, &secrets)?;
        self.put(KEY_AUDIT_CHAIN, &audit)?;
        self.put(KEY_TICKET, &ticket)?;
        self.put(KEY_IDENTITY, &identity)?;
        self.put(KEY_BOOTSTRAP, &bootstrap)?;
        self.put(KEY_TIMES, &times)?;
        self.persist()
    }

    fn touch_last_started_at(&self) -> Result<(), MetaError> {
        let now = UnixNanos::try_now()?.as_u64();
        let _guard = self.write_lock.lock();
        let mut times: PersistedTimes = match self.get(KEY_TIMES)? {
            Some(t) => t,
            None => PersistedTimes {
                created_at_ns: now,
                last_started_at_ns: now,
            },
        };
        times.last_started_at_ns = now;
        self.put(KEY_TIMES, &times)?;
        self.persist()
    }

    // -----------------------------------------------------------------
    // Internal key/value helpers
    // -----------------------------------------------------------------

    fn put<T: Serialize>(&self, key: &str, value: &T) -> Result<(), MetaError> {
        let bytes = encode(key, value)?;
        self.meta.insert(key.as_bytes(), bytes.as_slice())?;
        Ok(())
    }

    fn get<T: for<'de> Deserialize<'de>>(&self, key: &str) -> Result<Option<T>, MetaError> {
        let Some(entry) = self.meta.get(key.as_bytes())? else {
            return Ok(None);
        };
        let mut de = rmp_serde::Deserializer::from_read_ref(&entry[..]);
        let v = T::deserialize(&mut de).map_err(|e| MetaError::Encoding(format!("{key}: {e}")))?;
        let at_eof = matches!(serde::de::IgnoredAny::deserialize(&mut de), Err(rmp_serde::decode::Error::InvalidMarkerRead(ref e))
            if e.kind() == std::io::ErrorKind::UnexpectedEof);
        at_eof
            .then_some(Some(v))
            .ok_or_else(|| MetaError::Encoding(format!("{key}: trailing bytes")))
    }

    fn persist(&self) -> Result<(), MetaError> {
        self.db.persist(PersistMode::SyncAll)?;
        Ok(())
    }

    fn read_blob<T>(&self, key: &str) -> Result<Option<T>, MetaError>
    where
        T: for<'de> Deserialize<'de>,
    {
        self.get(key)
    }

    // -----------------------------------------------------------------
    // Getters (lock-free reads)
    // -----------------------------------------------------------------
    // Raw metadata-row fixtures for the migration and strict-length regression tests:
    // `blob_for_test` returns one value; set any `key` row (undecodable).
    #[cfg(test)]
    pub(crate) fn blob_for_test(&self, key: &str) -> Option<Vec<u8>> {
        self.meta
            .get(key.as_bytes())
            .ok()
            .flatten()
            .map(|value| value.to_vec())
    }
    /// Set an arbitrary metadata row so a test can seed an undecodable value.
    #[cfg(test)]
    pub(crate) fn set_raw_row_for_test(&self, key: &str, bytes: &[u8]) {
        self.meta
            .insert(key.as_bytes(), bytes)
            .expect("set raw meta row test fixture");
    }

    /// Read or durably create the nonsecret retention identity on schedule enablement.
    pub(crate) fn backup_owner_id(&self) -> Result<[u8; 16], MetaError> {
        let _guard = self.write_lock.lock();
        if let Some(value) = self.meta.get(KEY_BACKUP_OWNER_ID.as_bytes())? {
            return value[..].try_into().map_err(|_| {
                MetaError::Encoding("backup_owner_id_v1 must contain exactly 16 bytes".into())
            });
        }
        let mut id = [0u8; 16];
        try_random_bytes(&mut id)?;
        self.meta
            .insert(KEY_BACKUP_OWNER_ID.as_bytes(), id.as_slice())?;
        self.persist()?;
        Ok(id)
    }

    /// Last successful online-backup copy stamp, if the row was ever written.
    ///
    /// `None` means "no durable evidence yet" — never zero. Epoch SECONDS; the
    /// `_unix_ns` spelling is the shared accessor name, not the unit.
    pub(crate) fn backup_last_success_unix_ns(&self) -> Result<Option<u64>, MetaError> {
        self.get(KEY_BACKUP_LAST_SUCCESS_UNIX_SECS)
    }

    /// First arming of the backup schedule, if a schedule ever armed here
    /// (`None` = never armed, never zero). Epoch SECONDS.
    pub(crate) fn backup_armed_at_unix_secs(&self) -> Result<Option<u64>, MetaError> {
        self.get(KEY_BACKUP_ARMED_AT_UNIX_SECS)
    }

    /// Return the current `(server_secret, lockout_secret)` as a clonable
    /// `ServerSecrets` value.
    pub fn server_secrets(&self) -> Result<ServerSecrets, MetaError> {
        let p: PersistedSecrets = self
            .read_blob(KEY_SECRETS)?
            .ok_or(MetaError::NotInitialised(KEY_SECRETS))?;
        Ok(ServerSecrets {
            server_secret: bytes32(&p.server_secret),
            lockout_secret: bytes32(&p.lockout_secret),
        })
    }

    /// Current `audit_chain_key`.
    pub fn audit_chain_key(&self) -> Result<[u8; 32], MetaError> {
        let p: PersistedAuditChain = self
            .read_blob(KEY_AUDIT_CHAIN)?
            .ok_or(MetaError::NotInitialised(KEY_AUDIT_CHAIN))?;
        p.audit_chain_key
            .as_slice()
            .try_into()
            .map_err(|_| MetaError::Encoding("audit chain key must be exactly 32 bytes".into()))
    }

    /// Current ticket key plus optional previous key (during rotation overlap).
    pub fn ticket_keys(&self) -> Result<([u8; 32], Option<[u8; 32]>), MetaError> {
        let p: PersistedTicket = self
            .read_blob(KEY_TICKET)?
            .ok_or(MetaError::NotInitialised(KEY_TICKET))?;
        let current = bytes32(&p.ticket_key);
        let previous = p.ticket_key_previous.as_ref().map(|v| bytes32(v));
        Ok((current, previous))
    }

    /// Current Ed25519 identity seed (32 bytes).
    pub fn current_identity_seed(&self) -> Result<[u8; 32], MetaError> {
        let p: PersistedIdentity = self
            .read_blob(KEY_IDENTITY)?
            .ok_or(MetaError::NotInitialised(KEY_IDENTITY))?;
        Ok(bytes32(&p.current_seed))
    }

    /// Read or durably create the independent Ed25519 answer key.
    pub fn jack_answer_key(
        &self,
    ) -> Result<shamir_connect::common::crypto::Ed25519Keypair, MetaError> {
        jack_answer::answer_key(self)
    }

    /// The seed of that key, for the listener that signs with it.
    pub(crate) fn jack_answer_seed(&self) -> Result<Zeroizing<[u8; 32]>, MetaError> {
        jack_answer::answer_seed(self)
    }

    /// Whether the optional answer seed exists, without creating it.
    #[cfg(test)]
    pub(crate) fn has_jack_answer_seed(&self) -> Result<bool, MetaError> {
        jack_answer::has_seed(self)
    }

    /// Rehydrated [`ServerIdentityState`].
    pub fn identity_state(&self) -> Result<ServerIdentityState, MetaError> {
        let p: PersistedIdentity = self
            .read_blob(KEY_IDENTITY)?
            .ok_or(MetaError::NotInitialised(KEY_IDENTITY))?;
        let current_seed = bytes32(&p.current_seed);
        let previous_seed = p.previous_seed.as_ref().map(|v| bytes32(v));
        Ok(ServerIdentityState::from_material(
            &current_seed,
            previous_seed.as_ref(),
            p.rotation_until_ns,
            p.current_version,
        ))
    }

    /// Rehydrated [`BootstrapState`] (constructed via `from_meta`).
    pub fn bootstrap_state(&self) -> BootstrapState {
        let p: PersistedBootstrap =
            self.read_blob(KEY_BOOTSTRAP)
                .ok()
                .flatten()
                .unwrap_or(PersistedBootstrap {
                    bootstrap_token_hash: None,
                    bootstrap_token_expires_at_ns: None,
                    superuser_ever_existed: false,
                    bootstrap_username: None,
                    bootstrap_token_path: None,
                });
        let token_hash = p.bootstrap_token_hash.as_ref().map(|v| bytes32(v));
        BootstrapState::from_meta(
            token_hash,
            p.bootstrap_token_expires_at_ns,
            p.superuser_ever_existed,
        )
    }

    /// Audit checkpoint: `(seq, hmac)` if any has ever been stored.
    pub fn audit_checkpoint(&self) -> Option<AuditPosition> {
        let p: PersistedAuditCheckpoint = self.read_blob(KEY_AUDIT_CHECKPOINT).ok().flatten()?;
        Some((p.last_audit_seq, bytes32(&p.last_audit_hmac)))
    }

    /// Boot recovery anchor read; corruption is absence never (`pub(super)`).
    pub(super) fn audit_checkpoint_checked(&self) -> Result<Option<AuditPosition>, MetaError> {
        let Some(p) = self.read_blob::<PersistedAuditCheckpoint>(KEY_AUDIT_CHECKPOINT)? else {
            return Ok(None);
        };
        let hmac = p.last_audit_hmac.as_slice().try_into().map_err(|_| {
            MetaError::Encoding("audit checkpoint HMAC must be exactly 32 bytes".into())
        })?;
        Ok(Some((p.last_audit_seq, hmac)))
    }

    /// Server install time (set once on first init).
    pub fn created_at_ns(&self) -> u64 {
        self.read_blob::<PersistedTimes>(KEY_TIMES)
            .ok()
            .flatten()
            .map(|t| t.created_at_ns)
            .unwrap_or(0)
    }

    /// Last successful open / restart timestamp.
    pub fn last_started_at_ns(&self) -> u64 {
        self.read_blob::<PersistedTimes>(KEY_TIMES)
            .ok()
            .flatten()
            .map(|t| t.last_started_at_ns)
            .unwrap_or(0)
    }

    /// Read the bootstrap-token bookkeeping row ONCE and derive the
    /// `{active, username, expired}` snapshot the fail-closed TTL gate
    /// (`connection::handshake`) needs, **propagating any read/decode
    /// error instead of swallowing it via `.ok()`** (F-38, #846, P0).
    ///
    /// Returns `Ok(snapshot)` with `active = false` / `username = None` /
    /// `expired = false` when the row is genuinely absent — the same shape
    /// the granular `bootstrap_*` getters return for a missing row, so the
    /// gate's `Ok(_)` "proceed" arm is unchanged for the readable cases.
    /// Returns `Err(_)` ONLY on a real read/decode failure (fjall I/O or
    /// `rmp_serde` decode error on a corrupted blob), which the security
    /// gate must treat as fail-CLOSED (reject the login).
    ///
    /// Keep the derivation below in lockstep with `bootstrap_token_active`/
    /// `bootstrap_username`/`bootstrap_token_expired` — the granular
    /// getters remain for the two intentionally-lenient call sites
    /// (rotate-on-success, boot-time TTL sweep) and existing tests.
    pub fn read_bootstrap_token_state(
        &self,
        now_ns: u64,
    ) -> Result<BootstrapTokenSnapshot, MetaError> {
        let p: PersistedBootstrap = self
            .read_blob(KEY_BOOTSTRAP)?
            .unwrap_or(PersistedBootstrap {
                bootstrap_token_hash: None,
                bootstrap_token_expires_at_ns: None,
                superuser_ever_existed: false,
                bootstrap_username: None,
                bootstrap_token_path: None,
            });
        let active = p.bootstrap_token_hash.is_some();
        let username = p.bootstrap_username;
        let expired = p.bootstrap_token_hash.is_some()
            && p.bootstrap_token_expires_at_ns
                .is_some_and(|exp| exp <= now_ns);
        Ok(BootstrapTokenSnapshot {
            active,
            username,
            expired,
        })
    }

    /// True iff the bootstrap-token row currently has a token hash present.
    pub fn bootstrap_token_active(&self) -> bool {
        self.read_blob::<PersistedBootstrap>(KEY_BOOTSTRAP)
            .ok()
            .flatten()
            .and_then(|p| p.bootstrap_token_hash)
            .is_some()
    }

    /// Username the currently-outstanding bootstrap token was issued for,
    /// if any (matched against the login username to decide whether a
    /// successful auth should consume the token).
    pub fn bootstrap_username(&self) -> Option<String> {
        self.read_blob::<PersistedBootstrap>(KEY_BOOTSTRAP)
            .ok()
            .flatten()
            .and_then(|p| p.bootstrap_username)
    }

    /// On-disk path the currently-outstanding bootstrap token was written
    /// to, if any — used by both the boot-time TTL sweep and the
    /// consume-on-first-login path to know exactly which file to delete.
    pub fn bootstrap_token_path(&self) -> Option<PathBuf> {
        self.read_blob::<PersistedBootstrap>(KEY_BOOTSTRAP)
            .ok()
            .flatten()
            .and_then(|p| p.bootstrap_token_path)
    }

    pub(crate) fn bootstrap_token_file_record(
        &self,
    ) -> Result<Option<(PathBuf, [u8; 32])>, MetaError> {
        let Some((path, hash)) = self
            .read_blob::<PersistedBootstrap>(KEY_BOOTSTRAP)?
            .and_then(|p| Some((p.bootstrap_token_path?, p.bootstrap_token_hash?)))
        else {
            return Ok(None);
        };
        let hash = hash.as_slice().try_into().map_err(|_| {
            MetaError::Encoding("bootstrap token hash must contain exactly 32 bytes".into())
        })?;
        Ok(Some((path, hash)))
    }

    /// True iff a bootstrap-token hash is present AND its expiry has
    /// passed (`bootstrap_token_expires_at_ns <= now_ns`). Deliberately
    /// narrower than [`Self::bootstrap_token_active`], which only checks
    /// hash presence — callers that want "is a token outstanding at all"
    /// vs. "has it expired" need both meanings kept distinct.
    pub fn bootstrap_token_expired(&self, now_ns: u64) -> bool {
        self.read_blob::<PersistedBootstrap>(KEY_BOOTSTRAP)
            .ok()
            .flatten()
            .is_some_and(|p| {
                p.bootstrap_token_hash.is_some()
                    && p.bootstrap_token_expires_at_ns
                        .is_some_and(|exp| exp <= now_ns)
            })
    }

    /// True iff a superuser has EVER been provisioned (sticky flag).
    pub fn superuser_ever_existed(&self) -> bool {
        self.read_blob::<PersistedBootstrap>(KEY_BOOTSTRAP)
            .ok()
            .flatten()
            .map(|p| p.superuser_ever_existed)
            .unwrap_or(false)
    }

    // -----------------------------------------------------------------
    // Setters (each acquires `write_lock`, does RMW or pure write, fsyncs)
    // -----------------------------------------------------------------

    /// Move `current → previous`, install `new_key` as current, set
    /// `rotated_at_ns = now_ns`.
    pub fn rotate_ticket_key(&self, new_key: [u8; 32], now_ns: u64) -> Result<(), MetaError> {
        let _guard = self.write_lock.lock();
        let prior: PersistedTicket = self.get(KEY_TICKET)?.ok_or_else(|| missing(KEY_TICKET))?;
        let next = PersistedTicket {
            ticket_key: Zeroizing::new(new_key.to_vec()),
            ticket_key_previous: Some(prior.ticket_key),
            ticket_key_rotated_at_ns: now_ns,
        };
        self.put(KEY_TICKET, &next)?;
        self.persist()
    }

    /// Rotate the audit-chain HMAC key (current → previous, install new).
    pub fn rotate_audit_chain_key(&self, new_key: [u8; 32], now_ns: u64) -> Result<(), MetaError> {
        let _guard = self.write_lock.lock();
        let prior: PersistedAuditChain = self
            .get(KEY_AUDIT_CHAIN)?
            .ok_or_else(|| missing(KEY_AUDIT_CHAIN))?;
        let next = PersistedAuditChain {
            audit_chain_key: Zeroizing::new(new_key.to_vec()),
            audit_chain_key_previous: Some(prior.audit_chain_key),
            audit_chain_key_rotated_at_ns: now_ns,
        };
        self.put(KEY_AUDIT_CHAIN, &next)?;
        self.persist()
    }

    /// Rotate the anti-enumeration `server_secret`. `lockout_secret` is NEVER rotated.
    pub fn rotate_server_secret(&self, new_secret: [u8; 32], now_ns: u64) -> Result<(), MetaError> {
        let _guard = self.write_lock.lock();
        let prior: PersistedSecrets = self.get(KEY_SECRETS)?.ok_or_else(|| missing(KEY_SECRETS))?;
        let next = PersistedSecrets {
            server_secret: Zeroizing::new(new_secret.to_vec()),
            server_secret_previous: Some(prior.server_secret),
            server_secret_rotated_at_ns: now_ns,
            lockout_secret: prior.lockout_secret,
        };
        self.put(KEY_SECRETS, &next)?;
        self.persist()
    }

    /// Persist identity post-`rotate()`.
    pub fn store_identity_after_rotate(
        &self,
        current_seed: [u8; 32],
        previous_seed: [u8; 32],
        rotation_until_ns: u64,
        new_version: u64,
    ) -> Result<(), MetaError> {
        let _guard = self.write_lock.lock();
        let next = PersistedIdentity {
            current_seed: Zeroizing::new(current_seed.to_vec()),
            previous_seed: Some(Zeroizing::new(previous_seed.to_vec())),
            rotation_until_ns: Some(rotation_until_ns),
            current_version: new_version,
        };
        self.put(KEY_IDENTITY, &next)?;
        self.persist()
    }

    /// For a stolen copy of this store: replace all established key material
    /// and the optional Jack answer key in one durable batch. A missing answer
    /// row stays missing. Returns the new identity version and answer public
    /// key, if the answer key existed.
    pub(crate) fn replace_stolen_keys(
        &self,
        now_ns: u64,
    ) -> Result<(u64, Option<[u8; 32]>), MetaError> {
        let _guard = self.write_lock.lock();
        let prior: PersistedIdentity = self
            .get(KEY_IDENTITY)?
            .ok_or_else(|| missing(KEY_IDENTITY))?;
        let identity = PersistedIdentity {
            current_seed: fresh_key()?,
            previous_seed: None,
            rotation_until_ns: None,
            current_version: prior.current_version.saturating_add(1),
        };
        let secrets = PersistedSecrets {
            server_secret: fresh_key()?,
            server_secret_previous: None,
            server_secret_rotated_at_ns: now_ns,
            lockout_secret: fresh_key()?,
        };
        let ticket = PersistedTicket {
            ticket_key: fresh_key()?,
            ticket_key_previous: None,
            ticket_key_rotated_at_ns: now_ns,
        };
        jack_answer::validate_for_replace(self)?;
        let mut batch = self.db.batch().durability(Some(PersistMode::SyncAll));
        for (key, bytes) in [
            (KEY_IDENTITY, encode(KEY_IDENTITY, &identity)?),
            (KEY_SECRETS, encode(KEY_SECRETS, &secrets)?),
            (KEY_TICKET, encode(KEY_TICKET, &ticket)?),
        ] {
            batch.insert(&self.meta, key.as_bytes(), bytes.as_slice());
        }
        let answer_public = jack_answer::rotate_for_replace(self, &mut batch)?;
        batch.commit()?;
        self.persist()?;
        Ok((identity.current_version, answer_public))
    }

    /// Background-task callback after the 7-day overlap completes.
    pub fn finalize_identity_rotation(&self) -> Result<(), MetaError> {
        let _guard = self.write_lock.lock();
        let prior: PersistedIdentity = self
            .get(KEY_IDENTITY)?
            .ok_or_else(|| missing(KEY_IDENTITY))?;
        let next = PersistedIdentity {
            current_seed: prior.current_seed,
            previous_seed: None,
            rotation_until_ns: None,
            current_version: prior.current_version,
        };
        self.put(KEY_IDENTITY, &next)?;
        self.persist()
    }

    /// Install a fresh bootstrap-token hash + expiry, plus the username the
    /// token was issued for and the on-disk path it was written to (so the
    /// TTL sweep / consume-on-login paths know exactly what to delete).
    pub fn set_bootstrap_token(
        &self,
        username: &str,
        hash: [u8; 32],
        expires_at_ns: u64,
        token_path: PathBuf,
    ) -> Result<(), MetaError> {
        let _guard = self.write_lock.lock();
        let prior: PersistedBootstrap = self.get(KEY_BOOTSTRAP)?.unwrap_or(PersistedBootstrap {
            bootstrap_token_hash: None,
            bootstrap_token_expires_at_ns: None,
            superuser_ever_existed: false,
            bootstrap_username: None,
            bootstrap_token_path: None,
        });
        let next = PersistedBootstrap {
            bootstrap_token_hash: Some(Zeroizing::new(hash.to_vec())),
            bootstrap_token_expires_at_ns: Some(expires_at_ns),
            superuser_ever_existed: prior.superuser_ever_existed,
            bootstrap_username: Some(username.to_string()),
            bootstrap_token_path: Some(token_path),
        };
        self.put(KEY_BOOTSTRAP, &next)?;
        self.persist()
    }

    /// Atomically clear `bootstrap_token_hash` (plus `bootstrap_username` /
    /// `bootstrap_token_path`) and set `superuser_ever_existed = true`.
    /// Idempotent.
    pub fn consume_bootstrap_token(&self) -> Result<(), MetaError> {
        let _guard = self.write_lock.lock();
        let prior: PersistedBootstrap = self.get(KEY_BOOTSTRAP)?.unwrap_or(PersistedBootstrap {
            bootstrap_token_hash: None,
            bootstrap_token_expires_at_ns: None,
            superuser_ever_existed: false,
            bootstrap_username: None,
            bootstrap_token_path: None,
        });
        if prior.bootstrap_token_hash.is_none()
            && prior.bootstrap_token_expires_at_ns.is_none()
            && prior.bootstrap_username.is_none()
            && prior.bootstrap_token_path.is_none()
            && prior.superuser_ever_existed
        {
            return Ok(());
        }
        let next = PersistedBootstrap {
            bootstrap_token_hash: None,
            bootstrap_token_expires_at_ns: None,
            superuser_ever_existed: true,
            bootstrap_username: None,
            bootstrap_token_path: None,
        };
        self.put(KEY_BOOTSTRAP, &next)?;
        self.persist()
    }

    /// Persist a fresh audit-checkpoint snapshot.
    /// MONOTONIC (audit-chain review, finding 2): a write may never lower
    /// the stored anchor — a regression or digest conflict (constant-time
    /// compare) is a typed refusal; an identical write re-persists, healing
    /// an earlier insert whose sync failed. Genesis is `(1, zero digest)`.
    pub fn store_audit_checkpoint(
        &self,
        next_seq: u64,
        prev_hmac: [u8; 32],
    ) -> Result<(), MetaError> {
        let _guard = self.write_lock.lock();
        if next_seq == 0 {
            return Err(MetaError::Encoding(
                "audit checkpoint next sequence must be at least 1".into(),
            ));
        }
        if next_seq == 1 && !constant_time_eq(&prev_hmac, &[0u8; 32]) {
            return Err(MetaError::Encoding(
                "audit checkpoint at next sequence 1 must carry the zero genesis digest".into(),
            ));
        }
        if let Some((current_seq, current_hmac)) = self.audit_checkpoint_checked()? {
            if next_seq < current_seq {
                return Err(MetaError::Encoding(format!(
                    "refusing to lower the audit anchor from next sequence {current_seq} to \
                     {next_seq}"
                )));
            }
            if next_seq == current_seq {
                if !constant_time_eq(&prev_hmac, &current_hmac) {
                    return Err(MetaError::Encoding(format!(
                        "audit anchor digest conflict at next sequence {next_seq}"
                    )));
                }
                // Identical write: persist anyway in case the first insert
                // was visible but its sync failed.
                return self.persist();
            }
        }
        self.put(
            KEY_AUDIT_CHECKPOINT,
            &PersistedAuditCheckpoint {
                last_audit_seq: next_seq,
                last_audit_hmac: Zeroizing::new(prev_hmac.to_vec()),
            },
        )?;
        self.persist()
    }

    /// Offline-CLI seam (audit-chain review, finding 2): authenticate the
    /// durable audit history against BOTH trusted anchors (the appender
    /// checkpoint and this store's anchor, read strictly) and return the
    /// strict appender at the verified tail; a malformed meta anchor is a
    /// refusal, never absence.
    pub(crate) fn open_audit_recovered_strict(
        &self,
        data_dir: &Path,
        audit_chain_key: &[u8; 32],
    ) -> Result<(Arc<FjallAuditAppender>, AuditPosition), AuditRecoveryError> {
        let anchor_meta = data_dir.join("server_meta");
        let meta_err = |e: MetaError| AuditRecoveryError::Io {
            path: anchor_meta.clone(),
            source: std::io::Error::other(e),
        };
        let anchor = self.audit_checkpoint_checked().map_err(meta_err)?;
        FjallAuditAppender::open_recovered_strict(data_dir, audit_chain_key, anchor)
    }

    /// Load the last persisted lockout snapshot, if any.
    pub fn lockout_snapshot(&self) -> Result<Option<LockoutSnapshot>, MetaError> {
        self.read_blob::<LockoutSnapshot>(KEY_LOCKOUT_SNAPSHOT)
    }

    /// Persist a lockout snapshot.
    pub fn store_lockout_snapshot(&self, snapshot: &LockoutSnapshot) -> Result<(), MetaError> {
        let _guard = self.write_lock.lock();
        self.put(KEY_LOCKOUT_SNAPSHOT, snapshot)?;
        self.persist()
    }

    /// Load the last persisted rate-limit snapshot, if any.
    pub fn ratelimit_snapshot(&self) -> Result<Option<RateLimitSnapshot>, MetaError> {
        self.read_blob::<RateLimitSnapshot>(KEY_RATELIMIT_SNAPSHOT)
    }

    /// Persist a rate-limit snapshot.
    pub fn store_ratelimit_snapshot(&self, snapshot: &RateLimitSnapshot) -> Result<(), MetaError> {
        let _guard = self.write_lock.lock();
        self.put(KEY_RATELIMIT_SNAPSHOT, snapshot)?;
        self.persist()
    }

    /// Durably record the last successful online-backup copy stamp (epoch
    /// SECONDS; [`Self::backup_last_success_unix_ns`] reads it at boot). Takes
    /// `write_lock` like every other setter, keeping the one-`persist()` window.
    pub(crate) fn store_backup_last_success_unix_ns(&self, unix_ns: u64) -> Result<(), MetaError> {
        let _guard = self.write_lock.lock();
        self.put(KEY_BACKUP_LAST_SUCCESS_UNIX_SECS, &unix_ns)?;
        self.persist()
    }

    /// Durably record the schedule's FIRST arming stamp (epoch SECONDS); the
    /// boot wiring writes it only while [`Self::backup_armed_at_unix_secs`] is absent.
    pub(crate) fn store_backup_armed_at_unix_secs(&self, unix_secs: u64) -> Result<(), MetaError> {
        let _guard = self.write_lock.lock();
        self.put(KEY_BACKUP_ARMED_AT_UNIX_SECS, &unix_secs)?;
        self.persist()
    }

    /// Drop the armed-at row (no schedule configured) so re-enabling starts a
    /// fresh clock. An absent row is not an error.
    pub(crate) fn remove_backup_armed_at_unix_secs(&self) -> Result<(), MetaError> {
        let _guard = self.write_lock.lock();
        self.meta.remove(KEY_BACKUP_ARMED_AT_UNIX_SECS.as_bytes())?;
        self.persist()
    }

    /// Test-only bootstrap-row corruption helper.
    #[cfg(test)]
    pub(crate) fn corrupt_bootstrap_blob_for_test(&self) {
        self.meta
            .insert(
                KEY_BOOTSTRAP.as_bytes(),
                b"\x00\x01\x02 not-a-valid-msgpack-struct-blob \xff\xfe".as_slice(),
            )
            .expect("corrupt_bootstrap_blob_for_test: keyspace insert must succeed");
    }
}
// Helpers
fn encode<T: Serialize>(key: &str, value: &T) -> Result<Vec<u8>, MetaError> {
    rmp_serde::to_vec_named(value)
        .map_err(|e| MetaError::Encoding(format!("rmp encode {key}: {e}")))
}

pub(crate) fn fresh_seed() -> Result<Zeroizing<[u8; 32]>, MetaError> {
    let mut seed = Zeroizing::new([0u8; 32]);
    try_random_bytes(seed.as_mut())?;
    Ok(seed)
}

fn fresh_key() -> Result<Zeroizing<Vec<u8>>, MetaError> {
    let mut key = Zeroizing::new(vec![0u8; 32]);
    try_random_bytes(&mut key)?;
    Ok(key)
}

fn missing(key: &str) -> MetaError {
    MetaError::Encoding(format!("server_meta key missing: {key}"))
}

fn bytes32(v: &[u8]) -> [u8; 32] {
    let mut out = [0u8; 32];
    let n = v.len().min(32);
    out[..n].copy_from_slice(&v[..n]);
    out
}
